# Redstone RV32I-G: architecture and backplane

One instruction at a time walks a closed loop of real redstone, driven by four strobes. This
file is the contract between the component tiles. The numbers in it come from
[`src/plan.rs`](src/plan.rs) and [`src/clock.rs`](src/clock.rs), where tests check them;
`cargo run -- plan` prints them again.

**What exists:** buses, multiplexers, latches, control logic, the sequencer, and a closed 32-bit
loop that runs on them. All pass the design-rule check and run identically in `mc-tick` and
native `mc-tick-jit`. **What does not exist yet:** the assembled computer. Section 8 lists what
Stage 2 has to build and the open mismatches with the GPU.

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

**Strobes.** A strobe is 8 gt long, as the PC and register file demand.

| Strobe | Effect |
|---|---|
| `FETCH` | `IR` takes the instruction. `DATA` rises: the IMEM address switches from PC to ALU |
| `EXEC` | samples `is_halt`. If set, `HALT` suppresses the next two strobes |
| `MEM` | `WBR` takes the result; stores clock DMEM or the MMIO bridge |
| `WB` | clocks the register file and PC. `DATA` falls |

**Control equations** (`logic.rs`, each tested for every input):

* `pc_src = is_jal | is_jalr | is_branch & br_taken`
* `dmem_we = mem_write & addr[31:28] == 1`, `mmio_we = mem_write & addr[31:28] == 4`. Stores
  elsewhere do nothing.
* Read multiplexer: `sel = {addr[30], addr[28]}`: 0 IMEM, 1 DMEM, 2 MMIO.
* Writeback multiplexer: inputs a–d are ALU, memory, PC+4, immediate, the code of `wb_sel`.
* `next_pc[0]` is tied to 0, which is all `JALR` needs.
* `write_mask`: bytes selected by `addr[1:0]` and `mem_size`. Misaligned accesses are undefined.

## 2. Memory map

| Address | Contents |
|---|---|
| `0x0000_0000`–`0x0000_1FFF` | IMEM, 2,048 × 32, patchable by swapping bulbs, readable by loads |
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

Bit layouts are those of `research/riscv-teapot/SPEC.md`, section 4, which the firmware uses.

## 3. Bus rules

* Two blocks per bit, power 0 or 15 at every output, repeater-buffered.
* At most 14 dust between repeaters. Vanilla allows 15.
* All bits of a bus arrive in the same tick.
* **Flat** buses lie side by side. Looking along the flow, bit 0 is the leftmost lane; corners
  keep it there. The decoder outputs and the memory `addr` pins are mirrored: bit 0 rightmost.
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

`clock::sequencer(&ClockConfig)`. For the machine it measures 101 × 9 × 130 with 5,963 blocks.

| Input | | Output | |
|---|---|---|---|
| `run` | lever; low stops after the current instruction | `fetch` `exec` `mem` `wb` | strobes |
| `reset` | lever; a tap is enough and is remembered | `rst` | high around the reset cycle's `wb` |
| `halt_req` | `is_halt` from the decoder | `halted` | `HALT` latch |
| `stall` | high keeps the next instruction from starting | `parked` | no instruction running |
| | | `data` | high from `fetch` to `wb` |

One token circulates. It is either in the delay line or parked in a latch, so no lever can create
a second one or cut a strobe short.

* **Halt** acts within the instruction: `EXEC` sets it, `MEM` and `WB` do not fire. The PC stays on
  the `EBREAK` and nothing in the circuit is scheduled any more. Only a reset clears it.
* **Reset** runs one cycle with `rst` high, without `EXEC` and `MEM`. Its `WB` clocks zeros into the
  PC and registers, which reset synchronously. It works on a stopped machine as well.
* **After pasting**, with all levers off, wait one period and tap `reset`. Placement sends a glitch
  through the line and the latches keep whatever they catch.

The period is `fetch + exec + mem + wb + tail + 134` gt. The slots are free from 100/40/80/40/40 gt
upwards in steps of 2, the strobe width from 8 to 24 gt.

## 5. Component contract

`plan::COMPONENTS` holds port names, widths, the greatest latency and the reserved room.
`plan::accept(component, &tile)` checks a tile against it. Stage 2 must take pin positions from the
tile's own `inputs` and `outputs`, never from a document: they still move.

| Component | Inputs | Outputs | At most |
|---|---|---|---:|
| `imem` | `addr[11]` | `rdata[32]` | 224 gt |
| `dmem` | `addr[11]` `wdata[32]` `we` `we_mask[4]` `clk` | `rdata[32]` | 224 gt |
| `decoder` | `instr[32]` | `rs1_addr[5]` `rs2_addr[5]` `rd_addr[5]` `rf_we` `alu_op[4]` `alu_src_a` `alu_src_b` `br_op[3]` `is_branch` `is_jal` `is_jalr` `is_lui` `mem_read` `mem_write` `mem_size[2]` `mem_unsigned` `wb_sel[2]` `is_halt` | 44 gt |
| `imm_gen` | `instr[32]` | `imm[32]` | 44 gt |
| `regfile` | `rs1_addr[5]` `rs2_addr[5]` `rd_addr[5]` `rd_data[32]` `rd_we` `reset` `clk` | `rs1_data[32]` `rs2_data[32]` | 90 gt |
| `pc_unit` | `next_pc[32]` `pc_src` `pc_we` `reset` `clk` | `pc[32]` `pc_plus4[32]` | 52 gt |
| `alu` | `a[32]` `b[32]` `op[4]` `br_op[3]` | `y[32]` `br_taken` `zero` | 256 gt |
| `gpu` | `addr[7]` `wdata[32]` `we` `re` `clk` | `rdata[32]` `busy` | 1,270 gt |

All signals are active high. `alu_src_a`: 0 rs1, 1 PC. `alu_src_b`: 0 rs2, 1 immediate.
`mem_size`: 0 byte, 1 half, 2 word. `br_op` is `funct3`. `alu_op`: 0 ADD, 1 SUB, 2 SLL, 3 SLT,
4 SLTU, 5 XOR, 6 SRL, 7 SRA, 8 OR, 9 AND. `pc_we` is tied high: suppressing `WB` is what stops
the PC. Levers on input pins are test drivers and are replaced by the last repeater of the bus.

The sibling tiles as they stood on 27 December 2026, uncommitted work included, were built and
checked. All eight are accepted. Seven were also put through the design-rule check here; the GPU
was not. Findings:

* `pc_unit32` has one dust at (22, 7, 18) that nothing can power.
* IMEM and DMEM carry unsettled wire shapes. `BuiltTile::finish` corrects them after placing.

## 6. Floorplan

X points east, Z south; the reserved boxes include room for slower versions.

| Component | From | Reserved |
|---|---|---|
| `imem` | (0, 0, 0) | 701 × 109 × 575 |
| `dmem` | (0, 120, 0), above IMEM | 715 × 109 × 575 |
| `alu` | (30, 0, −600), north of the memories, flowing south | 148 × 97 × 524 |
| `regfile` | (−480, 0, −760), flowing east | 379 × 80 × 60 |
| `decoder` / `imm_gen` | (−760, 0, −940) / (−600, 0, −940) | 120 × 8 × 136 / 102 × 8 × 152 |
| `pc_unit` | (−70, 0, −300) | 36 × 66 × 29 |
| `gpu` | (762, 0, 26), east of the memories | 676 × 272 × 3373 |

The ALU ends at the memories' address pins. Their data comes out at the far corner, some
2,700 blocks from the writeback multiplexer. That run costs about 460–500 gt each for fetch and
load, and is the first thing to shorten if the machine is to be faster.

## 7. Timing budget

A bus takes 2 gt per 15 blocks; the budget adds a quarter for detours. Every strobe is padded to
reach its latch 160 gt after it leaves the sequencer, so strobes keep their distances.

`ClockConfig::MACHINE`: fetch 620, exec 640, mem 1,000, wb 200, tail 240, pulse 8, which makes
**2,834 gt per instruction**.

| Path | Needs | Has | Spare |
|---|---:|---:|---:|
| `WB` → `FETCH`: PC, IMEM, instruction latch | 934 | 994 | 60 |
| `FETCH` → `EXEC`: decoder, `halt_req` | 346 | 640 | 294 |
| `FETCH` → `MEM`: registers, ALU, memory, result latch | 1,588 | 1,640 | 52 |
| `FETCH` → `WB`: branch target at the PC | 786 | 1,840 | 1,054 |
| `MEM` → `WB`: result latch, register setup | 122 | 200 | 78 |
| `MEM` → launch: `stall` from the bridge | 318 | 440 | 122 |
| `WB` → launch: register hold | 90 | 240 | 150 |
| `MEM` → next address change: store hold | 228 | 324 | 96 |

These are estimates from component latencies and distances, not measurements of a routed machine.
Retune the slots when the routes exist. The present ALU (130 gt) and register file (40 gt) are
already faster than their ceilings and would save about 170 gt.

At 20 ticks per second an instruction takes 142 s. The machine is meant to be run by
`mc-tick-jit`, which needs the `live-wire-plans` feature of `mc-tick`.

## 8. What Stage 2 has to build

1. **Load/store unit.** No component steers store bytes to their lane or shifts and sign-extends
   loaded ones. `write_mask` exists; the budget allows 60 gt for the rest.
2. **MMIO bridge** between the register map above and the GPU. It latches the store at `MEM`, raises
   `stall`, runs the GPU clock until `busy` falls and copies math results into registers, so loads
   are ordinary reads. `FB_STATUS` must show busy to the very next instruction.
3. **Routes** between the components, with `Bus` and `route::connect`, then retuned slots.

**The GPU does not cover the firmware's register map yet.** It has five commands on its own word
addresses: pixel, line, clear, multiply, angle.

| Firmware expects | GPU has |
|---|---|
| `CMD_SWAP`, a hidden back buffer, `FRAME_COUNT` | one visible buffer, no swap |
| clear fills with `FB_COLOR` | clears to dark |
| `FB_LINE_PACKED` x0 6–0, y0 14–8, x1 22–16, y1 30–24 and colour in `FB_COLOR` | x0 6–0, y0 13–7, x1 20–14, y1 27–21, colour 28 |
| `MUL_A`, `MUL_B` 32 bits, `MUL_LO` and `MUL_Q8` | 16-bit operands, bits 23–8 of the product |
| signed 32-bit coordinates with clipping | 7-bit coordinates |
| `CYCLE_LO` | nothing; the bridge can count `WB` |

Packing, status and `CYCLE_LO` belong in the bridge. Swap, fill colour and the full product need a
decision: extend the GPU or change the firmware.

**The GPU will dominate the run time.** Its tested clock is 12,000 gt per pixel of a line. A frame of
`teapot_fast` averages 2,236 instructions, 209 lines and 2,579 line pixels: about 6 million gt in the CPU
and 33 million in the GPU. Its document calls these phases generous, so measuring the true
minimum is worth more than any gain in the CPU.

## 9. Evidence

`cargo test` drives real levers and steps both engines together. After every tick in which
anything switched, every gate of the native graph is compared with its block in `mc-tick`.

| Test | Shows |
|---|---|
| `contract` | the design-rule check refuses floating parts, long wires, undriven dust, wrong shapes, foreign blocks, shorted pins |
| `bus`, `select` | all 32 bits arrive in the same tick through runs, corners, lifts, twists, multiplexers and latches |
| `logic` | every input combination of the decoders; exact delay lines; no crosstalk between twelve crossed wires |
| `clock` | strobes exact to the tick for five configurations; `run`, `stall` and `reset` flipped at every tick of a cycle without a broken cycle; halt and restart |
| `dataloop` | a 32-bit loop of 37,329 blocks makes 65 correct steps, freezes on halt, clears on reset, restarts |
| `plan` | the floorplan has no overlaps and each path in section 7 has at least 40 gt to spare |

`cargo run -- check` rebuilds and checks every tile; `cargo run -- export DIR` saves them as `.schem`.
