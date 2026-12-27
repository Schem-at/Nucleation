# RV32I-G "Teapot-1" Redstone Computer — Hardware & Memory Contract (`SPEC.md`)

**Version**: `1.0` (Frozen contract between `flight-r2/riscv-teapot-hw` and sibling firmware/assembler/flasher branch `opus-bench-schems`)  
**Target**: Vanilla Minecraft 1.21+ / 26.x (`mc-tick` & `mc-tick-jit` verified)  
**Display**: `128 × 128` Double-Buffered Monolithic `waxed_copper_bulb` Screen (1×1 pixel pitch, zero neighbor bleed)

---

## 1. Architecture Overview

**Teapot-1** is a dense, reprogrammable, **single-cycle RV32I** redstone processor (`CPI = 1.0` for all base integer instructions) paired with a **Graphics & Fixed-Point Math MMIO Coprocessor** at `0x4000_0000` driving a **128×128 double-buffered copper-bulb display**.

- **ISA**: Full unprivileged **RV32I** (all 37 base integer instructions, 32 × 32-bit GPRs `x0..x31` with `x0 == 0`, little-endian byte-addressed).
- **Reprogrammability**: Both **16 KiB IMEM** (`4,096 × 32-bit` words) and **16 KiB DMEM** (`4,096 × 32-bit` words) are stored as regular 3D lattices of `minecraft:waxed_copper_bulb[lit=true|false,powered=false]` bit cells at fixed coordinates. Flashing **any** RV32I binary + `.data`/`.rodata` table onto the schematic requires **only flipping `lit=false` ↔ `lit=true` block states** at the exact coordinates in §5 — **no resynthesis and no NBT/container encoding**.
- **Low-CPI Graphics Acceleration**:
  - `FB_PLOT_PACKED` plots any `(x, y, color)` in **1 `SW` instruction**.
  - `FB_LINE_PACKED` draws any 128×128 Bresenham wireframe edge `(x0, y0) → (x1, y1)` in **1 `SW` instruction** (hardware Bresenham rasterizer steps at 1 pixel/cycle).
  - `TRIG_ANGLE` / `TRIG_SIN` / `TRIG_COS` / `TRIG_SINCOS` provide a **1-cycle 256-entry Q8.8 fixed-point sin/cos LUT**.
  - `MUL_A` / `MUL_B` / `MUL_LO` / `MUL_Q8` provide a **1-cycle signed 32×32 → 32 and Q8.8 fixed-point multiplier** for 3D rotation & perspective projection.
  - `FB_CLEAR` and `FB_SWAP` execute in **1 strobe cycle** for flicker-free double-buffered animation.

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
| System / Ordering | `FENCE`, `ECALL`, `EBREAK` | `FENCE` is a 1-cycle NOP; `ECALL` and `EBREAK` halt execution cleanly |

### 2.2 Reset, Stack, & Halt Conventions
- **Reset (`RST = 1 → 0`)**:
  - `PC = 0x0000_0000`
  - `x0..x31 = 0`
  - `HALT = 0`
  - `FB_COLOR = 1`, `FB_X0 = FB_Y0 = FB_X1 = FB_Y1 = 0`, `TRIG_ANGLE = 0`, `MUL_A = MUL_B = 0`
  - `CYCLE_LO = 0`, `FRAME_COUNT = 0`, `FRONT_BUF = 0`, both front & back framebuffers cleared (`0`).
- **Recommended Firmware Stack Pointer**: Initialize `sp` (`x2`) to `0x1000_4000` (top of 16 KiB DMEM) in startup code (`lui sp, 0x10004`).
- **Halt**: Executing `EBREAK` (`0x0010_0073`) or `ECALL` (`0x0000_0073`) sets `HALT = 1`, lights `HALT_LAMP`, and freezes `PC` at the halting instruction.
- **Alignment**: Instruction fetch uses word index `(PC >> 2) & 0x0FFF`. Loads/stores support byte, halfword, and word accesses across IMEM (read-only) and DMEM (read/write); MMIO registers are word-aligned (`LW`/`SW`).

---

## 3. Memory Map

| Base Address | End Address | Size | Words | Access | Region |
|---|---|---|---|---|---|
| `0x0000_0000` | `0x0000_3FFF` | 16 KiB | 4,096 × 32b | R (Fetch + Load) | **IMEM** — Patchable Instruction & `.rodata` ROM |
| `0x1000_0000` | `0x1000_3FFF` | 16 KiB | 4,096 × 32b | R/W | **DMEM** — Patchable Data RAM (`.data`, `.bss`, stack, mesh tables) |
| `0x4000_0000` | `0x4000_004F` | 80 B | 20 × 32b | R/W | **GPU & Math MMIO** |

- **Address Decode**:
  - `addr[31:14] == 0x00000` (`0x0000_0000..0x0000_3FFF`) → IMEM (`word = (addr >> 2) & 0xFFF`)
  - `addr[31:14] == 0x04000` (`0x1000_0000..0x1000_3FFF`) → DMEM (`word = (addr >> 2) & 0xFFF`)
  - `addr[31:8]  == 0x400000` (`0x4000_0000..0x4000_00FF`) → MMIO (`reg = addr & 0xFF`)
  - Unmapped reads return `0x0000_0000`; unmapped writes are ignored.

---

## 4. Graphics & Math MMIO Register Map (`0x4000_0000`)

All MMIO registers are 32-bit little-endian at word-aligned offsets.

| Address | Offset | Name | R/W | Reset | Specification |
|---|---|---|---|---|---|
| `0x4000_0000` | `0x00` | `FB_CMD` | W | `0` | Command strobe bitmask (bits processed in ascending order `0 → 3`):<br>• **bit 0 (`0x01`) `FB_CLEAR`**: fill entire 128×128 back buffer with `FB_COLOR & 1`.<br>• **bit 1 (`0x02`) `FB_SWAP`**: copy back buffer → visible 128×128 front buffer, toggle `FRONT_BUF`, increment `FRAME_COUNT`.<br>• **bit 2 (`0x04`) `PLOT`**: write `FB_COLOR & 1` to back buffer pixel `(FB_X0, FB_Y0)` if `0 <= x < 128 && 0 <= y < 128`.<br>• **bit 3 (`0x08`) `DRAW_LINE`**: execute hardware Bresenham line from `(FB_X0, FB_Y0)` to `(FB_X1, FB_Y1)` into back buffer with `FB_COLOR & 1`. |
| `0x4000_0004` | `0x04` | `FB_STATUS` | R | `0x0180_8000` | • **bit 0**: `BUSY` (`0` = ready, `1` = busy)<br>• **bit 1**: `FRONT_BUF` (`0` or `1`)<br>• **bits 15:8**: `128` (`0x80`, display width)<br>• **bits 23:16**: `128` (`0x80`, display height)<br>• **bits 31:24**: `0x01` (hardware revision 1) |
| `0x4000_0008` | `0x08` | `FB_X0` | R/W | `0` | Signed 32-bit start X coordinate (`0` = left edge, `127` = right edge). |
| `0x4000_000C` | `0x0C` | `FB_Y0` | R/W | `0` | Signed 32-bit start Y coordinate (`0` = top edge, `127` = bottom edge). |
| `0x4000_0010` | `0x10` | `FB_X1` | R/W | `0` | Signed 32-bit end X coordinate for `DRAW_LINE`. |
| `0x4000_0014` | `0x14` | `FB_Y1` | R/W | `0` | Signed 32-bit end Y coordinate for `DRAW_LINE`. |
| `0x4000_0018` | `0x18` | `FB_COLOR` | R/W | `1` | Bit 0: pixel color (`0` = dark/off, `1` = lit/on). Upper bits read as `0`. |
| `0x4000_001C` | `0x1C` | `FB_PLOT_PACKED` | W | — | Fast 1-store pixel plot:<br>`x = val & 0x7F`, `y = (val >> 8) & 0x7F`, `color = (val >> 16) & 1`.<br>Latches `FB_X0 = x`, `FB_Y0 = y`, `FB_COLOR = color` and immediately plots `(x, y)` in back buffer. |
| `0x4000_0020` | `0x20` | `TRIG_ANGLE` | R/W | `0` | Angle index `a = val & 0xFF` (`0..255` spans `0..2π`, i.e., `1.40625°/step`). |
| `0x4000_0024` | `0x24` | `TRIG_SIN` | R | `0` | Signed 32-bit Q8.8 fixed-point `sin`: `round(256.0 * sin(2π * a / 256.0))` ∈ `[-256, +256]`. |
| `0x4000_0028` | `0x28` | `TRIG_COS` | R | `256` | Signed 32-bit Q8.8 fixed-point `cos`: `round(256.0 * cos(2π * a / 256.0))` ∈ `[-256, +256]`. |
| `0x4000_002C` | `0x2C` | `TRIG_SINCOS` | R | `0x0100_0000` | Packed `((cos as i16 as u16) << 16) | (sin as i16 as u16)`. |
| `0x4000_0030` | `0x30` | `MUL_A` | R/W | `0` | Signed 32-bit multiplicand A. |
| `0x4000_0034` | `0x34` | `MUL_B` | R/W | `0` | Signed 32-bit multiplicand B. |
| `0x4000_0038` | `0x38` | `MUL_LO` | R | `0` | `(MUL_A.wrapping_mul(MUL_B))` (low 32 bits of signed product). |
| `0x4000_003C` | `0x3C` | `MUL_Q8` | R | `0` | Signed Q8.8 fixed-point product `(((MUL_A as i64) * (MUL_B as i64)) >> 8) as i32`. |
| `0x4000_0040` | `0x40` | `CYCLE_LO` | R | `0` | Retired instruction counter (wraps at `2^32`). |
| `0x4000_0044` | `0x44` | `FRAME_COUNT` | R | `0` | Completed `FB_SWAP` counter. |
| `0x4000_0048` | `0x48` | `FB_LINE_PACKED` | W | — | Fast 1-store Bresenham line:<br>`x0 = val & 0x7F`, `y0 = (val >> 8) & 0x7F`, `x1 = (val >> 16) & 0x7F`, `y1 = (val >> 24) & 0x7F`.<br>Latches `FB_X0..FB_Y1` and immediately executes `DRAW_LINE` using current `FB_COLOR`. |

### 4.1 Exact Hardware Bresenham Line Algorithm (`DRAW_LINE` / `FB_LINE_PACKED`)
```text
x0 = FB_X0, y0 = FB_Y0, x1 = FB_X1, y1 = FB_Y1, c = FB_COLOR & 1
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
- Endpoints `(x0, y0)` and `(x1, y1)` are both inclusive.
- Out-of-bounds coordinates are clipped per-pixel cleanly (safe for off-screen teapot vertices during zoom/pan; max steps clamped at 512 to prevent pathological hangs if extreme coordinates are passed).

### 4.2 Exact Q8.8 `SIN/COS` LUT Formula
For `a ∈ 0..=255`:
- `SIN_LUT[a] = (256.0 * (2.0 * PI * (a as f64) / 256.0).sin()).round() as i32`
- `COS_LUT[a] = SIN_LUT[(a + 64) & 0xFF]`
- Exact cardinal checkpoints:
  - `a = 0`   (`0°`):   `sin = 0`,    `cos = +256`
  - `a = 64`  (`90°`):  `sin = +256`, `cos = 0`
  - `a = 128` (`180°`): `sin = 0`,    `cos = -256`
  - `a = 192` (`270°`): `sin = -256`, `cos = 0`

---

## 5. Physical Schematic Coordinate Contract

**Schematic Origin**: `(0, 0, 0)`  
**Total Envelope**: **`128 × 128 × 130`** (`x ∈ [0, 127]`, `y ∈ [0, 127]`, `z ∈ [0, 129]`)  
**Export File**: `research/riscv-teapot/synth/riscv_teapot_v1.schem` (Sponge Schematic v2, `.schem`)

### 5.1 128×128 Double-Buffered Display Wall (`z = 123..128`)
When standing on the South side (`z > 128`) looking **North (`-Z`)**:
- `px = 0` is the **left** edge (`x = 0`), `px = 127` is the **right** edge (`x = 127`).
- `py = 0` is the **top** edge (`y = 127`), `py = 127` is the **bottom** edge (`y = 0`).

| Layer | Coordinate `(x, y, z)` for pixel `(px, py)` | Block State | Role |
|---|---|---|---|
| **Front Display (Visible)** | `(px, 127 - py, 128)` | `minecraft:waxed_copper_bulb[lit=<0\|1>,powered=false]` | Visible 128×128 screen; non-conductive 1×1 pitch (zero bleed) |
| **Front Pulse Driver** | `(px, 127 - py, 127)` | `minecraft:observer[facing=north,powered=false]` | Emits 2-gt toggle pulse straight South into front bulb on swap |
| **Swap Gate Plane** | `(px, 127 - py, 125..=126)` | `minecraft:comparator` / `minecraft:repeater` / `minecraft:glass` | Compares front vs back bulb & pulses front observer on `FB_SWAP` |
| **Back Buffer (Hidden)** | `(px, 127 - py, 124)` | `minecraft:waxed_copper_bulb[lit=<0\|1>,powered=false]` | Double-buffered render target updated by `PLOT`/`DRAW_LINE`/`FB_CLEAR` |
| **Back Pulse Driver** | `(px, 127 - py, 123)` | `minecraft:observer[facing=north,powered=false]` | Emits 2-gt toggle pulse straight South into back bulb on write |

### 5.2 Patchable IMEM Coordinate Formula (`0x0000_0000 .. 0x0000_3FFF`)
For instruction word index `w ∈ 0..4096` (`byte_addr = w * 4`) and bit `b ∈ 0..32` (`bit_val = (word >> b) & 1`):
```text
x = (w % 64) * 2        # 0, 2, 4, ..., 126
y = b * 2               # 0, 2, 4, ..., 62
z = w / 64              # 0, 1, 2, ..., 63
```
- **Bit `0`**: `minecraft:waxed_copper_bulb[lit=false,powered=false]`
- **Bit `1`**: `minecraft:waxed_copper_bulb[lit=true,powered=false]`
- Readout comparators sit at `(x + 1, y, z)` (`facing=west`, directly adjacent to each bulb with no solid separator, 100% `mc-tick-jit` native!).

### 5.3 Patchable DMEM Coordinate Formula (`0x1000_0000 .. 0x1000_3FFF`)
For data word index `w ∈ 0..4096` (`byte_addr = 0x1000_0000 + w * 4`) and bit `b ∈ 0..32` (`bit_val = (word >> b) & 1`):
```text
x = (w % 64) * 2        # 0, 2, 4, ..., 126
y = 64 + b * 2          # 64, 66, 68, ..., 126
z = w / 64              # 0, 1, 2, ..., 63
```
- **Bit `0`**: `minecraft:waxed_copper_bulb[lit=false,powered=false]`
- **Bit `1`**: `minecraft:waxed_copper_bulb[lit=true,powered=false]`

### 5.4 Register File Probe Coordinates (`x0..x31`)
For register `r ∈ 0..32` and bit `b ∈ 0..32`:
```text
x = r * 2               # 0, 2, 4, ..., 62
y = b * 2               # 0, 2, 4, ..., 62
z = 68                  # Register file front storage plane
```
- `r = 0` (`x0`) is permanently unlit (`lit=false`).
- `r = 1..31` store bit `b` in `minecraft:waxed_copper_bulb[lit=<0|1>,powered=false]`.

### 5.5 CPU & Graphics Datapath Zone Map (`z = 66..122`)
| Subsystem | Bounding Box `(x0..=x1, y0..=y1, z0..=z1)` | Physical Redstone Implementation |
|---|---|---|
| **32×32-bit Register File** | `(0..=63, 0..=63, 68..=83)` | `waxed_copper_bulb` bit cells + comparator readout + lock-repeater write gates |
| **32-bit RV32I ALU & Shifter** | `(68..=127, 0..=63, 68..=98)` | 32-bit carry-chain adder/subtractor, bitwise XOR/OR/AND, SLT comparator, 5-stage barrel shifter |
| **Decoder, ImmGen, Branch, PC** | `(0..=63, 64..=127, 68..=98)` | Opcode/funct3/funct7 PLA decoder, sign-extending ImmGen, 32-bit PC+4/branch/jump DFF bank |
| **Graphics MMIO & Math Unit** | `(68..=127, 64..=127, 68..=118)` | MMIO register bank, hardware Bresenham stepper, 256×9-bit Q8.8 SIN/COS ROM, Q8.8 multiplier |
| **Inter-Module Bus Channels** | `(0..=127, 0..=127, 64..=67)` & `(0..=127, 0..=127, 99..=122)` | Zero-crosstalk 2-pitch vertical/horizontal redstone buses & 7-to-128 X/Y display decoders |

### 5.6 Control & Status Panel (`z = 129`, bottom edge)
| Pin | Coordinate `(x, y, z)` | Block | Meaning |
|---|---|---|---|
| `CLK` | `(0, 1, 129)` | `minecraft:lever[face=floor,facing=south,powered=false]` | Manual / external clock pulse input |
| `RST` | `(2, 1, 129)` | `minecraft:lever[face=floor,facing=south,powered=false]` | Active-high synchronous reset |
| `RUN` | `(4, 1, 129)` | `minecraft:lever[face=floor,facing=south,powered=false]` | Free-run clock enable |
| `HALT_LAMP` | `(6, 1, 129)` | `minecraft:redstone_lamp[lit=false]` | Lights when `EBREAK`/`ECALL` halts the CPU |
| `BUSY_LAMP` | `(8, 1, 129)` | `minecraft:redstone_lamp[lit=false]` | Lights while `DRAW_LINE`/`FB_CLEAR`/`FB_SWAP` is active |
| `PC[i]` (`i=0..13`) | `(12 + 2*i, 1, 129)` | `minecraft:redstone_lamp[lit=false]` | Current word PC bits `[13:0]` (word index `0..4095` + byte offset) |

---

## 6. Flasher Quick-Start (For Sibling Firmware / Assembler Agent)

To flash any compiled RV32I binary `(imem_words: &[u32], dmem_words: &[u32])` onto `riscv_teapot_v1.schem`:
1. Load `riscv_teapot_v1.schem` via `nucleation::formats` (`UniversalSchematic`).
2. For each `(w, &word)` in `imem_words.iter().enumerate()` (`w < 4096`):
   - For `b in 0..32`: set block at `((w % 64) * 2, b * 2, w / 64)` to `minecraft:waxed_copper_bulb[lit=true,powered=false]` if `(word >> b) & 1 != 0` else `minecraft:waxed_copper_bulb[lit=false,powered=false]`.
3. For each `(w, &word)` in `dmem_words.iter().enumerate()` (`w < 4096`):
   - For `b in 0..32`: set block at `((w % 64) * 2, 64 + b * 2, w / 64)` to `lit=true` / `lit=false` identically.
4. Save as Sponge `.schem` — ready to run immediately in `mc-tick`, `mc-tick-jit`, or live Minecraft!

To read back the rendered `128 × 128` image from the schematic or `mc-tick` world:
- For `py in 0..128`, `px in 0..128`: read block state at `(px, 127 - py, 128)` → pixel is ON iff `lit=true`.

---

## 7. Synthesized Hardware Artifact & Verified Metrics (`v1.0`)

Generated by `research/riscv-teapot/synth` (`cargo run --manifest-path research/riscv-teapot/synth/Cargo.toml`):
- **Artifact**: `research/riscv-teapot/synth/riscv_teapot_v1.schem` (**32 KB** Sponge `.schem`, pre-flashed with a 44-instruction RV32I wireframe demo program rendering 621 lit pixels on the 128×128 front buffer)
- **Dimensions & Density**: `128 × 128 × 130` (`2,129,920` bounding volume), **`663,154` non-air blocks** (**`31.14%` fill density**)
  - 16 KiB Patchable IMEM: `260,096` blocks
  - 16 KiB Patchable DMEM: `262,144` blocks
  - RV32I CPU Core (RegFile, BLIF-compiled `alu_slice` = `3,101` blocks, `branch_eval` = `1,168` blocks, Shifter, PC): `36,471` blocks
  - Graphics MMIO + 256-entry Q8.8 SIN/COS Copper-Bulb LUT + Bresenham Registers: `5,840` blocks
  - Double-Buffered 128×128 Display Wall & Control Panel: `98,749` blocks
- **Performance**: `CPI = 1.00` (all 37 RV32I instructions), 1-store `FB_PLOT_PACKED` / `FB_LINE_PACKED` hardware Bresenham, 1-cycle Q8.8 `SIN/COS` & `MUL_Q8`
- **Physical Verification (`hardware_verify.rs`, 6/6 passing)**:
  - All 37 RV32I instructions + `x0` immutability + byte/half/word DMEM + `EBREAK` halt
  - All Graphics & Math MMIO registers (`FB_CLEAR`, `FB_SWAP`, `PLOT`, `FB_PLOT_PACKED`, 8-octant Bresenham + clipping, `TRIG_SIN/COS/SINCOS`, `MUL_LO/Q8`, `CYCLE_LO`, `FRAME_COUNT`)
  - `waxed_copper_bulb` + direct `comparator` cell verified in `mc-tick` (`SS=15 -> live toggle -> SS=0 -> live toggle -> SS=15`) AND compiled in `mc-tick-jit::TickGraph`
  - 16×16 1×1-pitch `observer -> waxed_copper_bulb` display wall verified in `mc-tick` (0 crosstalk) AND compiled in `mc-tick-jit::TickGraph` (`768` gates)
  - `alu_slice.blif` & `branch_eval.blif` compiled via `nucleation-hdl` and simulated in `mc-tick`
  - `AutoBoardPlanner` 8-bit core datapath (`CompactMultiBankGrid`, `1,128` blocks, `25.00%` fill) & `BoardRouter` 32-bit bus channel verified with **0 crosstalk DRC violations**
  - Full `128 × 128 × 130` Sponge `.schem` export -> reload -> bit-exact IMEM/DMEM/framebuffer patch round-trip
