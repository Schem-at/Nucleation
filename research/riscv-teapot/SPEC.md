# RV32I-G "Teapot-1" Redstone Computer — Hardware & Memory Contract (`SPEC.md`)

**Version**: `1.1` (Unified Hardware ↔ Firmware Contract: verified end-to-end with `firmware/roms/{selftest,teapot,life}` and `firmware/flash_program.py`)  
**Target**: Vanilla Minecraft 1.21+ / 26.x (`mc-tick` & `mc-tick-jit` verified)  
**Display**: `128 × 128` Double-Buffered Monolithic `waxed_copper_bulb` Screen (1×1 pixel pitch, zero neighbor bleed)

---

## 1. Architecture Overview

**Teapot-1** is an ultra-dense (`128 × 128 × 47`, `47.13%` functional block fill), reprogrammable, **single-cycle RV32I** redstone processor (`CPI = 1.00` for all base integer instructions) paired with a **Graphics & Fixed-Point Math MMIO Coprocessor** at `0x4000_0000` driving a **128×128 double-buffered copper-bulb display**.

- **ISA**: Full unprivileged **RV32I** (all 37 base integer instructions, 32 × 32-bit GPRs `x0..x31` with `x0 == 0`, little-endian byte-addressed).
- **Reprogrammability**: Both **4 KiB IMEM** (`1,024 × 32-bit` words) and **4 KiB DMEM** (`1,024 × 32-bit` words) are stored as regular 3D lattices of `minecraft:waxed_copper_bulb[lit=true|false,powered=false]` bit cells at fixed coordinates, paired with a ready-to-use `nucleation-flash-map/1` JSON map ([riscv_teapot_v1.map.json](synth/riscv_teapot_v1.map.json)). Flashing **any** RV32I binary + `.data`/`.rodata` table onto `riscv_teapot_v1.schem` requires **only flipping `lit=false` ↔ `lit=true` block states** at the exact coordinates in §5 — **no resynthesis and no NBT/container encoding**.
- **Low-CPI Graphics Acceleration**:
  - `PLOT` (`0x08`) lights any pixel `(x, y)` in **1 `SW` instruction**.
  - `DRAW_LINE` (`0x0C`) draws any 128×128 Bresenham wireframe edge `(x0, y0) → (x1, y1)` in **1 `SW` instruction** (hardware Bresenham rasterizer steps at 1 pixel/cycle).
  - `SIN_LUT` (`0x1000..0x13FC`) and `COS_LUT` (`0x1400..0x17FC`) provide direct word-indexed **1-cycle 256-entry Q8.8 fixed-point sin/cos ROM tables** (`round(256 · sin(2πi/256))`).
  - `FB_CLEAR` (`0x00`) and `FB_SWAP` (`0x04`) execute in **1 strobe cycle** for flicker-free double-buffered animation.
  - Extended non-overlapping registers (`0x14..0x48`) additionally expose `FB_INFO`, `FB_COLOR`, color-aware `FB_PLOT_COLOR`/`FB_LINE_COLOR`, `TRIG_*`, 1-cycle signed `MUL_LO`/`MUL_Q8`, `CYCLE_LO`, and `FRAME_COUNT`.

---

## 2. RV32I ISA & Execution Contract

### 2.1 Supported Instructions (All 37 Base RV32I Opcodes)
| Category | Instructions | Notes |
|---|---|---|
| Upper Immediate | `LUI`, `AUIPC` | Standard RV32I |
| Control Flow | `JAL`, `JALR` | `JALR` clears bit 0 of target (`(rs1 + imm) & !1`) |
| Branches | `BEQ`, `BNE`, `BLT`, `BGE`, `BLTU`, `BGEU` | Signed (`BLT`/`BGE`) and unsigned (`BLTU`/`BGEU`) |
| Loads | `LB`, `LH`, `LW`, `LBU`, `LHU` | Little-endian; valid on IMEM, DMEM, and word-aligned MMIO |
| Stores | `SB`, `SH`, `SW` | Little-endian; valid on DMEM and word-aligned MMIO (stores to IMEM are ignored) |
| ALU Immediate | `ADDI`, `SLTI`, `SLTIU`, `XORI`, `ORI`, `ANDI`, `SLLI`, `SRLI`, `SRAI` | Shift amount = `shamt[4:0]` |
| ALU Register | `ADD`, `SUB`, `SLL`, `SLT`, `SLTU`, `XOR`, `SRL`, `SRA`, `OR`, `AND` | Shift amount = `rs2[4:0]` |
| System / Ordering | `FENCE`, `ECALL`, `EBREAK` | `FENCE` is a 1-cycle NOP; `ECALL`, `EBREAK`, and self-jump `j .` halt cleanly |

### 2.2 Reset, Stack, & Halt Conventions
- **Reset (`RST = 1 → 0`)**: `PC = 0x0000_0000`, `x0..x31 = 0`, `HALT = 0`, `FB_COLOR = 1`, `CYCLE_LO = 0`, `FRAME_COUNT = 0`, both front & back framebuffers cleared (`0`).
- **Firmware Stack Pointer**: `firmware/programs/platform.inc` initializes `sp` (`x2`) to `0x0001_0800` (top of 2 KiB minimum DMEM; hardware provides 4 KiB up to `0x0001_1000`).
- **Halt**: Executing `EBREAK`, `ECALL`, or a self-jump `j .` (`jal x0, 0`) sets `HALT = 1` and lights `HALT_LAMP`.

---

## 3. Memory Map

| Base Address | End Address | Size | Words | Access | Region |
|---|---|---|---|---|---|
| `0x0000_0000` | `0x0000_0FFF` | 4 KiB | 1,024 × 32b | R (Fetch + Load) | **IMEM** — Patchable Instruction ROM |
| `0x0001_0000` | `0x0001_0FFF` | 4 KiB | 1,024 × 32b | R/W | **DMEM** — Patchable Data RAM (`.data`, `.bss`, stack, mesh tables; also aliased at `0x1000_0000`) |
| `0x4000_0000` | `0x4000_17FF` | 6 KiB | — | R/W | **GPU & Math MMIO** (`0x00..0x48` regs + `0x1000`/`0x1400` SIN/COS LUT ROM) |

---

## 4. Graphics & Math MMIO Register Map (`0x4000_0000`)

All MMIO registers are 32-bit little-endian at word-aligned offsets. Primary offsets (`0x00..0x10`, `0x1000`, `0x1400`) match `firmware/rvkit/platform.py` and `firmware/programs/platform.inc` 1:1.

| Address | Offset | Name | R/W | Specification |
|---|---|---|---|---|
| `0x4000_0000` | `0x00` | `FB_CLEAR` | W | Clear entire 128×128 back buffer to `0` (written value ignored). |
| `0x4000_0004` | `0x04` | `FB_SWAP` | W | Present back buffer → visible 128×128 front buffer, toggle `FRONT_BUF`, increment `FRAME_COUNT`. |
| `0x4000_0008` | `0x08` | `PLOT` | W | Light pixel `(x, y)` to `1`: `x = val[6:0]`, `y = val[14:8]`. |
| `0x4000_000C` | `0x0C` | `DRAW_LINE` | W | Hardware Bresenham line lighting pixels to `1`: `x0 = val[6:0]`, `y0 = val[14:8]`, `x1 = val[22:16]`, `y1 = val[30:24]`. |
| `0x4000_0010` | `0x10` | `GPU_STATUS` | R | Bit 0 = `BUSY` (`0` = ready; single-cycle/stalling hardware returns `0`). |
| `0x4000_0014` | `0x14` | `FB_INFO` | R | `0x0180_8000 \| ((FRONT_BUF & 1) << 1)` (rev 1, 128×128). |
| `0x4000_0018` | `0x18` | `FB_COLOR` | R/W | Bit 0 = color for extended `FB_LINE_COLOR` (reset `1`). |
| `0x4000_001C` | `0x1C` | `FB_PLOT_COLOR` | W | Color-aware plot: `x = val[6:0]`, `y = val[14:8]`, `color = val[16]`. |
| `0x4000_0020` | `0x20` | `TRIG_ANGLE` | R/W | Angle index `a = val[7:0]` (`0..255` spans `0..2π`). |
| `0x4000_0024` | `0x24` | `TRIG_SIN` | R | Signed Q8.8 `sin(TRIG_ANGLE)`. |
| `0x4000_0028` | `0x28` | `TRIG_COS` | R | Signed Q8.8 `cos(TRIG_ANGLE)`. |
| `0x4000_002C` | `0x2C` | `TRIG_SINCOS` | R | Packed `(cos[15:0] << 16) \| sin[15:0]`. |
| `0x4000_0030` | `0x30` | `MUL_A` | R/W | Signed 32-bit multiplicand A. |
| `0x4000_0034` | `0x34` | `MUL_B` | R/W | Signed 32-bit multiplicand B. |
| `0x4000_0038` | `0x38` | `MUL_LO` | R | Low 32 bits of `MUL_A * MUL_B`. |
| `0x4000_003C` | `0x3C` | `MUL_Q8` | R | Signed Q8.8 product `((MUL_A as i64 * MUL_B as i64) >> 8) as i32`. |
| `0x4000_0040` | `0x40` | `CYCLE_LO` | R | Retired instruction counter (wraps at `2^32`). |
| `0x4000_0044` | `0x44` | `FRAME_COUNT` | R | Completed `FB_SWAP` counter. |
| `0x4000_0048` | `0x48` | `FB_LINE_COLOR` | W | Bresenham line using current `FB_COLOR` (`0` or `1`). |
| `0x4000_1000` | `0x1000..0x13FC` | `SIN_LUT[0..255]` | R | 256 words: `round(256 · sin(2πi/256))`, sign-extended 32-bit. |
| `0x4000_1400` | `0x1400..0x17FC` | `COS_LUT[0..255]` | R | 256 words: `round(256 · cos(2πi/256))`, sign-extended 32-bit. |

### 4.1 Exact Hardware Bresenham Line Algorithm (`DRAW_LINE` / `FB_LINE_COLOR`)
```text
dx = abs(x1 - x0),   sx = if x0 < x1 { 1 } else { -1 }
dy = -abs(y1 - y0),  sy = if y0 < y1 { 1 } else { -1 }
err = dx + dy
loop:
    if 0 <= x0 < 128 && 0 <= y0 < 128: back_buf[y0][x0] = c
    if x0 == x1 && y0 == y1: break
    e2 = 2 * err
    if e2 >= dy: err += dy; x0 += sx
    if e2 <= dx: err += dx; y0 += sy
```
Endpoints `(x0, y0)` and `(x1, y1)` are both inclusive and match `firmware/rvkit/platform.py::line_points` pixel-for-pixel.

---

## 5. Physical Schematic Coordinate Contract (`128 × 128 × 47`)

**Schematic Origin**: `(0, 0, 0)`  
**Total Envelope**: **`128 × 128 × 47`** (`x ∈ [0, 127]`, `y ∈ [0, 127]`, `z ∈ [0, 46]`; volume = `770,048` blocks)  
**Base Schematic**: `research/riscv-teapot/synth/riscv_teapot_v1.schem`  
**Flash Map (`nucleation-flash-map/1`)**: `research/riscv-teapot/synth/riscv_teapot_v1.map.json`  
**Pre-Flashed Utah Teapot Showcase Schematic**: `research/riscv-teapot/synth/riscv_teapot_flashed_teapot.schem`

### 5.1 128×128 Double-Buffered Display Wall (`z = 38..45`)
When standing on the South side (`z > 45`) looking **North (`-Z`)**:
- `px = 0` is the **left** edge (`x = 0`), `px = 127` is the **right** edge (`x = 127`).
- `py = 0` is the **top** edge (`y = 127`), `py = 127` is the **bottom** edge (`y = 0`).

| Layer | Coordinate `(x, y, z)` for pixel `(px, py)` | Block State | Role |
|---|---|---|---|
| **Front Display (Visible)** | `(px, 127 - py, 45)` | `minecraft:waxed_copper_bulb[lit=<0\|1>,powered=false]` | Visible 128×128 screen; non-conductive 1×1 pitch (zero bleed) |
| **Front Pulse Driver** | `(px, 127 - py, 44)` | `minecraft:observer[facing=north,powered=false]` | Emits 2-gt toggle pulse straight South into front bulb on swap |
| **Swap Gate Plane** | `(px, 127 - py, 42..=43)` | `minecraft:comparator` / `minecraft:repeater` / `minecraft:smooth_stone_slab[type=top]` | Compares front vs back bulb & pulses front observer on `FB_SWAP` |
| **Back Buffer (Hidden)** | `(px, 127 - py, 41)` | `minecraft:waxed_copper_bulb[lit=<0\|1>,powered=false]` | Double-buffered render target updated by `PLOT`/`DRAW_LINE`/`FB_CLEAR` |
| **Back Pulse Driver** | `(px, 127 - py, 40)` | `minecraft:observer[facing=north,powered=false]` | Emits 2-gt toggle pulse straight South into back bulb on write |
| **X/Y Address Decoders** | `(x, y, 38..=39)` | Wired redstone buses & copper-bulb latches on top-slabs | 7-to-128 X & Y display address distribution spines |

### 5.2 Patchable IMEM Coordinate Formula (`0x0000_0000 .. 0x0000_0FFF`)
For instruction word index `w ∈ 0..1024` (`byte_addr = w * 4`) and bit `b ∈ 0..32` (`bit_val = (word >> b) & 1`):
```text
x = (w % 64) * 2        # 0, 2, 4, ..., 126
y = b * 2               # 0, 2, 4, ..., 62
z = w / 64              # 0, 1, 2, ..., 15
```
- **Bit `0`**: `minecraft:waxed_copper_bulb[lit=false,powered=false]`
- **Bit `1`**: `minecraft:waxed_copper_bulb[lit=true,powered=false]`
- Every single bit cell (`100%`) has a direct adjacent readout `comparator[facing=west]` at `(x + 1, y, z)` supported on `smooth_stone_slab[type=top]` at `(x + 1, y - 1, z)` (`mc-tick-jit` native).

### 5.3 Patchable DMEM Coordinate Formula (`0x0001_0000 .. 0x0001_0FFF`)
For data word index `w ∈ 0..1024` (`byte_addr = 0x0001_0000 + w * 4`) and bit `b ∈ 0..32` (`bit_val = (word >> b) & 1`):
```text
x = (w % 64) * 2        # 0, 2, 4, ..., 126
y = 64 + b * 2          # 64, 66, 68, ..., 126
z = w / 64              # 0, 1, 2, ..., 15
```
- **Bit `0`**: `minecraft:waxed_copper_bulb[lit=false,powered=false]`
- **Bit `1`**: `minecraft:waxed_copper_bulb[lit=true,powered=false]`
- Every single bit cell (`100%`) has a direct adjacent readout `comparator[facing=west]` at `(x + 1, y, z)` on `smooth_stone_slab[type=top]`.

### 5.4 Register File Probe Coordinates (`x0..x31`)
For register `r ∈ 0..32` and bit `b ∈ 0..32`:
```text
x = r * 2               # 0, 2, 4, ..., 62
y = b * 2               # 0, 2, 4, ..., 62
z = 18                  # Register file copper-bulb storage plane
```
- `r = 0` (`x0`) is permanently unlit (`lit=false`); direct readout comparators sit at `z = 19`, write pulse observers at `z = 17`.

### 5.5 CPU & Graphics Datapath Zone Map (`z = 16..37`)
| Subsystem | Bounding Box `(x0..=x1, y0..=y1, z0..=z1)` | Physical Redstone Implementation |
|---|---|---|
| **IMEM/DMEM Bus Channel** | `(0..=127, 0..=127, 16..=16)` | 64-bit horizontal fetch + data buses on top-slabs |
| **32×32-bit Register File** | `(0..=63, 0..=63, 17..=25)` | `waxed_copper_bulb` bit cells + direct comparators + `rs1`/`rs2`/`rd` bus rails |
| **32-bit RV32I ALU & Shifter** | `(66..=127, 0..=63, 18..=36)` | `nucleation-hdl` BLIF `alu_slice` + 32-bit carry chain + 5-stage barrel shifter |
| **Decoder, Branch, AutoPlan Core, PC** | `(0..=63, 64..=127, 18..=36)` | `nucleation-hdl` BLIF `branch_eval` + `AutoBoardPlanner` 0-DRC core datapath + 32-bit PC bank |
| **Graphics MMIO & SIN/COS ROM** | `(66..=127, 64..=127, 18..=36)` | Real 256×10-bit Q8.8 SIN/COS copper-bulb ROM + Bresenham stepper + MMIO/MUL registers |

### 5.6 Control & Status Panel (`z = 46`, bottom edge)
| Pin | Coordinate `(x, y, z)` | Block | Meaning |
|---|---|---|---|
| `CLK` | `(0, 1, 46)` | `minecraft:lever[face=floor,facing=south,powered=false]` | Manual / external clock pulse input |
| `RST` | `(2, 1, 46)` | `minecraft:lever[face=floor,facing=south,powered=false]` | Active-high synchronous reset |
| `RUN` | `(4, 1, 46)` | `minecraft:lever[face=floor,facing=south,powered=false]` | Free-run clock enable |
| `HALT_LAMP` | `(6, 1, 46)` | `minecraft:redstone_lamp[lit=false]` | Lights when `EBREAK`/`ECALL`/`j .` halts the CPU |
| `BUSY_LAMP` | `(8, 1, 46)` | `minecraft:redstone_lamp[lit=false]` | Lights while `DRAW_LINE`/`FB_CLEAR`/`FB_SWAP` is active |
| `PC[i]` (`i=0..13`) | `(12 + 2*i, 1, 46)` | `minecraft:redstone_lamp[lit=false]` | Current PC bits `[13:0]` |

---

## 6. Flashing With `firmware/flash_program.py`

Any compiled firmware JSON in `research/riscv-teapot/firmware/roms/` can be flashed directly onto `riscv_teapot_v1.schem` using the shipped flash map:
```sh
python3 research/riscv-teapot/firmware/flash_program.py write \
  --map research/riscv-teapot/synth/riscv_teapot_v1.map.json \
  research/riscv-teapot/synth/riscv_teapot_v1.schem \
  research/riscv-teapot/firmware/roms/teapot.json \
  out_teapot.schem
```
To read back the rendered `128 × 128` image from the schematic or `mc-tick` world:
- For `py in 0..128`, `px in 0..128`: read block state at `(px, 127 - py, 45)` → pixel is ON iff `lit=true`.

---

## 7. Synthesized Hardware Artifacts & Verified Metrics (`v1.1`)

Generated by `research/riscv-teapot/synth` (`cargo run --manifest-path research/riscv-teapot/synth/Cargo.toml`):
- **Base Schematic**: `research/riscv-teapot/synth/riscv_teapot_v1.schem` (**13 KB** Sponge `.schem`)
- **Flash Map**: `research/riscv-teapot/synth/riscv_teapot_v1.map.json` (verified with `firmware/flash_program.py` for both `teapot.json` and `life.json`)
- **Pre-Flashed Utah Teapot Showcase**: `research/riscv-teapot/synth/riscv_teapot_flashed_teapot.schem` (**17 KB** Sponge `.schem`, flashed with `teapot.{imem,dmem}.bin` + iconic 3/4 view Utah Teapot frame with `1,029` lit copper-bulb pixels on the `z = 45` front wall)
- **Dimensions & Density**: `128 × 128 × 47` (`770,048` bounding volume — **2.77× denser** than v1.0), **`362,935` non-air blocks** (**`47.13%` fill density**, **0 floating redstone support violations**)
  - 4 KiB Patchable IMEM: `97,280` blocks
  - 4 KiB Patchable DMEM: `98,304` blocks
  - RV32I CPU Core (RegFile, BLIF `alu_slice` = `3,101`, `branch_eval` = `1,168`, `AutoBoardPlanner` 0-DRC core = `1,128`, Shifter, PC, Bus): `53,282` blocks
  - Graphics MMIO + 256×10-bit Q8.8 SIN/COS Copper-Bulb ROM + Bresenham Registers: `10,080` blocks
  - Double-Buffered 128×128 Display Wall, X/Y Decoders, & Control Panel: `103,989` blocks
- **End-to-End Firmware Verification (`end_to_end_teapot.rs` + `hardware_verify.rs`, 8/8 passing)**:
  - `selftest.bin` (600 IMEM / 9 DMEM words): **PASS** (`dmem[0] = 0`, 2,419 instrs, `CPI = 1.00`, 81-pixel checkmark)
  - `teapot.bin` (201 IMEM / 225 DMEM words): **PASS** (33 frames, `~18,990` instr/frame, `CPI = 1.00`, exact 32-frame 360° periodicity, 1,029 lit pixels on frame 3, `32 × 32` center crop verified in `mc-tick` + `mc-tick-jit` with `3,072` gates and **0 crosstalk**)
  - `life.bin` (134 IMEM / 132 DMEM words, reflashed onto the **exact same schematic**): **PASS** (271 generations, `~12,565` instr/gen, `CPI = 1.00`, exact steady-state period-30 Gosper Glider Gun + Eater match)
  - `AutoBoardPlanner` 8-bit core datapath (`CompactMultiBankGrid`, `1,128` blocks, `25.00%` fill) & `BoardRouter` 32-bit bus channel: **0 crosstalk DRC violations**
  - Full schematic physical support-validity DRC (`check_schematic_support_validity`): **0 violations** across all `362,935` blocks
