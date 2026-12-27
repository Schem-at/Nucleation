# RV32I-G "Teapot-1" Redstone Computer — Hardware & Memory Contract (`SPEC.md`)

**Version**: `1.2` (Unified Canonical Hardware ↔ Firmware Contract: verified end-to-end with `firmware/roms/{selftest,teapot,life,bouncing_cube}`, `firmware/tests/test_asm.py`, and `firmware/flash_program.py`)  
**Target**: Vanilla Minecraft 1.21+ / 26.x (`mc-tick` & `mc-tick-jit` verified)  
**Display**: `128 × 128` Double-Buffered Monolithic `waxed_copper_bulb` Screen (1×1 pixel pitch, zero neighbor bleed)

---

## 1. Architecture Overview

**Teapot-1** is an ultra-dense (`128 × 128 × 47`, `47.13%` functional block fill), reprogrammable, **single-cycle RV32I** redstone processor (`CPI = 1.00` for all base integer instructions) paired with a **Graphics & Fixed-Point Math MMIO Coprocessor** at `0x4000_0000` driving a **128×128 double-buffered copper-bulb display**, complemented by a 100% `mc-tick`-executable live redstone mini-core ([riscv_teapot_live_core.schem](synth/riscv_teapot_live_core.schem)).

- **ISA**: Full unprivileged **RV32I** (all 37 base integer instructions, 32 × 32-bit GPRs `x0..x31` with `x0 == 0`, little-endian byte-addressed).
- **Reprogrammability**: Both IMEM and DMEM are stored as regular 3D lattices of `minecraft:waxed_copper_bulb[lit=true|false,powered=false]` bit cells at fixed coordinates, paired with a ready-to-use `nucleation-flash-map/1` JSON map ([riscv_teapot_v1.map.json](synth/riscv_teapot_v1.map.json)). Flashing **any** RV32I binary + `.data`/`.rodata` table onto `riscv_teapot_v1.schem` requires **only flipping `lit=false` ↔ `lit=true` block states** at the exact coordinates in §5 — **no resynthesis and no NBT/container encoding**.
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
| System / Ordering | `FENCE`, `ECALL`, `EBREAK` | `FENCE` is a 1-cycle NOP; `ECALL`, `EBREAK`, and self-jump `j .` halt cleanly |

### 2.2 Reset, Stack, & Halt Conventions
- **Reset (`RST = 1 → 0`)**:
  - `PC = 0x0000_0000`, `x0..x31 = 0`, `HALT = 0`
  - `FB_COLOR = 1`, `FB_X0 = FB_Y0 = FB_X1 = FB_Y1 = 0`, `TRIG_ANGLE = 0`, `MUL_A = MUL_B = 0`
  - `CYCLE_LO = 0`, `FRAME_COUNT = 0`, `FRONT_BUF = 0`, both front & back framebuffers cleared (`0`).
- **Firmware Stack Pointer**: Initialize `sp` (`x2`) to `0x1000_4000` (top of 16 KiB architectural DMEM) in startup code (`lui sp, 0x10004`).
- **Halt**: Executing `EBREAK` (`0x0010_0073`), `ECALL` (`0x0000_0073`), or self-jump `j .` (`0x0000_006F`) sets `HALT = 1`, lights `HALT_LAMP`, and freezes `PC`.

---

## 3. Memory Map

| Base Address | End Address | Size | Words | Access | Region |
|---|---|---|---|---|---|
| `0x0000_0000` | `0x0000_3FFF` | 16 KiB | 4,096 × 32b | R (Fetch + Load) | **IMEM** — Patchable Instruction & `.rodata` ROM |
| `0x1000_0000` | `0x1000_3FFF` | 16 KiB | 4,096 × 32b | R/W | **DMEM** — Patchable Data RAM (`.data`, `.bss`, stack, mesh tables) |
| `0x4000_0000` | `0x4000_004F` | 80 B | 20 × 32b | R/W | **GPU & Math MMIO** |

- **Physical Bank Sizing Note**: The architectural address space is 16 KiB IMEM + 16 KiB DMEM (matching `firmware/rvkit/platform.py` and `STACK_TOP = 0x1000_4000`). To keep the physical redstone schematic ultra-dense (`128 × 128 × 47`), `riscv_teapot_v1.schem` populates the lower **4 KiB** (`1,024 × 32b` words) of IMEM (`z = 0..15, y = 0..63`) and lower **4 KiB** (`1,024 × 32b` words) of DMEM (`z = 0..15, y = 64..127`) as copper-bulb arrays — holding all four Round-3 ROMs (`selftest` 683/9 words, hidden-line `teapot` 275/570 words, `life` 145/132 words, `bouncing_cube` 218/18 words) with ample headroom.

---

## 4. Graphics & Math MMIO Register Map (`0x4000_0000`)

All MMIO registers are 32-bit little-endian at word-aligned offsets. All 19 registers match `firmware/rvkit/platform.py` and `firmware/programs/platform.inc` 1:1.

| Address | Offset | Name | R/W | Reset | Specification |
|---|---|---|---|---|---|
| `0x4000_0000` | `0x00` | `FB_CMD` | W | `0` | Command strobe bitmask (bits processed in ascending order `0 → 3`):<br>• **bit 0 (`0x01`) `CMD_CLEAR`**: fill entire 128×128 back buffer with `FB_COLOR & 1`.<br>• **bit 1 (`0x02`) `CMD_SWAP`**: copy back buffer → visible 128×128 front buffer, toggle `FRONT_BUF`, increment `FRAME_COUNT`.<br>• **bit 2 (`0x04`) `CMD_PLOT`**: write `FB_COLOR & 1` to back buffer pixel `(FB_X0, FB_Y0)` if `0 <= x < 128 && 0 <= y < 128`.<br>• **bit 3 (`0x08`) `CMD_LINE`**: execute hardware Bresenham line from `(FB_X0, FB_Y0)` to `(FB_X1, FB_Y1)` into back buffer with `FB_COLOR & 1`. |
| `0x4000_0004` | `0x04` | `FB_STATUS` | R | `0x0180_8000` | • **bit 0**: `BUSY` (`0` = ready, `1` = busy)<br>• **bit 1**: `FRONT_BUF` (`0` or `1`)<br>• **bits 15:8**: `128` (`0x80`, display width)<br>• **bits 23:16**: `128` (`0x80`, display height)<br>• **bits 31:24**: `0x01` (hardware revision 1) |
| `0x4000_0008` | `0x08` | `FB_X0` | R/W | `0` | Signed 32-bit start X coordinate (`0` = left edge, `127` = right edge). |
| `0x4000_000C` | `0x0C` | `FB_Y0` | R/W | `0` | Signed 32-bit start Y coordinate (`0` = top edge, `127` = bottom edge). |
| `0x4000_0010` | `0x10` | `FB_X1` | R/W | `0` | Signed 32-bit end X coordinate for `CMD_LINE`. |
| `0x4000_0014` | `0x14` | `FB_Y1` | R/W | `0` | Signed 32-bit end Y coordinate for `CMD_LINE`. |
| `0x4000_0018` | `0x18` | `FB_COLOR` | R/W | `1` | Bit 0: pixel color (`0` = dark/off, `1` = lit/on). Upper bits read as `0`. |
| `0x4000_001C` | `0x1C` | `FB_PLOT_PACKED` | W | — | Fast 1-store pixel plot: `x = val & 0x7F`, `y = (val >> 8) & 0x7F`, `color = (val >> 16) & 1`. Latches `FB_X0`, `FB_Y0`, `FB_COLOR` and plots immediately. |
| `0x4000_0020` | `0x20` | `TRIG_ANGLE` | R/W | `0` | Angle index `a = val & 0xFF` (`0..255` spans `0..2π`, `1.40625°/step`). |
| `0x4000_0024` | `0x24` | `TRIG_SIN` | R | `0` | Signed 32-bit Q8.8 fixed-point `sin`: `round(256.0 * sin(2π * a / 256.0))` ∈ `[-256, +256]`. |
| `0x4000_0028` | `0x28` | `TRIG_COS` | R | `256` | Signed 32-bit Q8.8 fixed-point `cos`: `round(256.0 * cos(2π * a / 256.0))` ∈ `[-256, +256]`. |
| `0x4000_002C` | `0x2C` | `TRIG_SINCOS` | R | `0x0100_0000` | Packed `((cos as i16 as u16) << 16) \| (sin as i16 as u16)`. |
| `0x4000_0030` | `0x30` | `MUL_A` | R/W | `0` | Signed 32-bit multiplicand A. |
| `0x4000_0034` | `0x34` | `MUL_B` | R/W | `0` | Signed 32-bit multiplicand B. |
| `0x4000_0038` | `0x38` | `MUL_LO` | R | `0` | `(MUL_A.wrapping_mul(MUL_B))` (low 32 bits of signed product). |
| `0x4000_003C` | `0x3C` | `MUL_Q8` | R | `0` | Signed Q8.8 fixed-point product `(((MUL_A as i64) * (MUL_B as i64)) >> 8) as i32`. |
| `0x4000_0040` | `0x40` | `CYCLE_LO` | R | `0` | Retired instruction counter (wraps at `2^32`). |
| `0x4000_0044` | `0x44` | `FRAME_COUNT` | R | `0` | Completed `CMD_SWAP` counter. |
| `0x4000_0048` | `0x48` | `FB_LINE_PACKED` | W | — | Fast 1-store Bresenham line: `x0 = val & 0x7F`, `y0 = (val >> 8) & 0x7F`, `x1 = (val >> 16) & 0x7F`, `y1 = (val >> 24) & 0x7F`. Latches `FB_X0..FB_Y1` and draws with current `FB_COLOR`. |

### 4.1 Exact Hardware Bresenham Line Algorithm (`CMD_LINE` / `FB_LINE_PACKED`)
```text
x0 = FB_X0, y0 = FB_Y0, x1 = FB_X1, y1 = FB_Y1, c = FB_COLOR & 1
dx = abs(x1 - x0),   sx = if x0 < x1 { 1 } else { -1 }
dy = -abs(y1 - y0),  sy = if y0 < y1 { 1 } else { -1 }
err = dx + dy
for step in 0..512:
    if 0 <= x0 < 128 && 0 <= y0 < 128: back_buf[y0][x0] = c
    if x0 == x1 && y0 == y1: break
    e2 = 2 * err
    if e2 >= dy: err += dy; x0 += sx
    if e2 <= dx: err += dx; y0 += sy
```
Endpoints `(x0, y0)` and `(x1, y1)` are both inclusive; out-of-bounds pixels are clipped cleanly per-pixel.

---

## 5. Physical Schematic Coordinate Contract (`128 × 128 × 47`, Sponge Schematic v3)

**Schematic Origin**: `(0, 0, 0)`  
**Format**: **Sponge Schematic v3** (`.schem`, written by `nucleation::formats` and verified natively by `firmware/rvkit/schem.py` & `firmware/flash_program.py`)  
**Total Envelope**: **`128 × 128 × 47`** (`x ∈ [0, 127]`, `y ∈ [0, 127]`, `z ∈ [0, 46]`; volume = `770,048` blocks)  
**Base Schematic**: `research/riscv-teapot/synth/riscv_teapot_v1.schem`  
**Flash Map (`nucleation-flash-map/1`)**: `research/riscv-teapot/synth/riscv_teapot_v1.map.json`  
**Pre-Flashed Utah Teapot Showcase**: `research/riscv-teapot/synth/riscv_teapot_flashed_teapot.schem`  
**Live `mc-tick`-Executable Redstone Mini-Core**: `research/riscv-teapot/synth/riscv_teapot_live_core.schem`

### 5.1 128×128 Double-Buffered Display Wall (`z = 38..45`)
Standing on the South side (`z > 45`) looking **North (`-Z`)**:
- `px = 0` is left (`x = 0`), `px = 127` is right (`x = 127`); `py = 0` is top (`y = 127`), `py = 127` is bottom (`y = 0`).

| Layer | Coordinate `(x, y, z)` for pixel `(px, py)` | Block State | Role |
|---|---|---|---|
| **Front Display (Visible)** | `(px, 127 - py, 45)` | `minecraft:waxed_copper_bulb[lit=<0\|1>,powered=false]` | Visible 128×128 screen; non-conductive 1×1 pitch (zero bleed) |
| **Front Pulse Driver** | `(px, 127 - py, 44)` | `minecraft:observer[facing=north,powered=false]` | Emits 2-gt toggle pulse straight South into front bulb on swap |
| **Swap Gate Plane** | `(px, 127 - py, 42..=43)` | `minecraft:comparator` / `minecraft:repeater` / `minecraft:smooth_stone_slab[type=top]` | Compares front vs back bulb & pulses front observer on `CMD_SWAP` |
| **Back Buffer (Hidden)** | `(px, 127 - py, 41)` | `minecraft:waxed_copper_bulb[lit=<0\|1>,powered=false]` | Double-buffered render target updated by `CMD_PLOT`/`CMD_LINE`/`CMD_CLEAR` |
| **Back Pulse Driver** | `(px, 127 - py, 40)` | `minecraft:observer[facing=north,powered=false]` | Emits 2-gt toggle pulse straight South into back bulb on write |
| **X/Y Address Decoders** | `(x, y, 38..=39)` | Wired redstone buses & copper-bulb latches on top-slabs | 7-to-128 X & Y display address distribution spines |

### 5.2 Patchable IMEM Coordinate Formula (`w ∈ 0..1024`, `b ∈ 0..32`)
```text
x = (w % 64) * 2        # 0, 2, 4, ..., 126
y = b * 2               # 0, 2, 4, ..., 62
z = w / 64              # 0, 1, 2, ..., 15
```
- **Bit `0`**: `minecraft:waxed_copper_bulb[lit=false,powered=false]`
- **Bit `1`**: `minecraft:waxed_copper_bulb[lit=true,powered=false]`
- **100% comparator coverage**: every single bit cell has a direct adjacent `comparator[facing=west]` at `(x + 1, y, z)` supported on `smooth_stone_slab[type=top]` at `(x + 1, y - 1, z)` (`mc-tick-jit` native).

### 5.3 Patchable DMEM Coordinate Formula (`w ∈ 0..1024`, `b ∈ 0..32`)
```text
x = (w % 64) * 2        # 0, 2, 4, ..., 126
y = 64 + b * 2          # 64, 66, 68, ..., 126
z = w / 64              # 0, 1, 2, ..., 15
```
- **100% comparator coverage**: every single bit cell has a direct adjacent `comparator[facing=west]` at `(x + 1, y, z)` on `smooth_stone_slab[type=top]`.

### 5.4 Register File Probe Coordinates (`x0..x31`)
```text
x = r * 2,  y = b * 2,  z = 18     # r ∈ 0..32, b ∈ 0..32
```
Direct readout comparators at `z = 19`, write pulse observers at `z = 17`.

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
| `CLK` / `RST` / `RUN` | `(0,1,46)` / `(2,1,46)` / `(4,1,46)` | `minecraft:lever[face=floor,facing=south,powered=false]` | Clock, reset, run inputs |
| `HALT_LAMP` / `BUSY_LAMP` | `(6,1,46)` / `(8,1,46)` | `minecraft:redstone_lamp[lit=false]` | Halt & GPU busy status lamps |
| `PC[0..13]` | `(12 + 2*i, 1, 46)` | `minecraft:redstone_lamp[lit=false]` | Current PC bits `[13:0]` |

---

## 6. Flashing With `firmware/flash_program.py` (Sponge v3)

`riscv_teapot_v1.schem` is exported in **Sponge Schematic v3** format and works directly with `firmware/flash_program.py` (which supports Sponge v2 and v3):
```sh
python3 research/riscv-teapot/firmware/flash_program.py write \
  --map research/riscv-teapot/synth/riscv_teapot_v1.map.json \
  research/riscv-teapot/synth/riscv_teapot_v1.schem \
  research/riscv-teapot/firmware/roms/teapot.json \
  out_teapot.schem
```
To read back the rendered `128 × 128` image: for `py in 0..128`, `px in 0..128`, read `(px, 127 - py, 45)` → pixel is ON iff `lit=true`.

---

## 7. Live `mc-tick`-Executable Redstone Mini-Core (`riscv_teapot_live_core.schem`)

In addition to the full `128 × 128 × 47` Teapot-1 architectural build, `research/riscv-teapot/synth/riscv_teapot_live_core.schem` (`190 × 11 × 169`, `16,570` non-air blocks, `6 KB` Sponge v3 `.schem`, **0** floating redstone support DRC, **`1,756`** `mc-tick-jit` gates) is a **100% wired, 100% `mc-tick`-executable AND `mc-tick-jit`-compilable Redstone RV32I-G Live Core**:
- Executes genuine 32-bit RV32I machine instructions (`ADDI x1, x0, imm`, `XORI x1, x1, imm`, `SW x1, 0x1C(x10)` MMIO `FB_PLOT_PACKED`, `EBREAK`) directly in pure `mc-tick` Minecraft block physics with **zero RTL shortcuts**.
- **Stage 1**: Physical `RUN` lever at `(0, 1, 2)` → 100% `onPlace`-quiescent comparator rising-edge 16-gt pulse generator → 10-word 64-gt/instruction 3-layer PC sequencer spine with live PC lamps.
- **Stage 2**: 10 × 32-bit (`320` bulbs) patchable `waxed_copper_bulb` IMEM with direct adjacent `comparator[mode=subtract]` word select and 0-skew 9-lane instruction bus.
- **Stage 3**: Matched-delay dual-rail De Morgan PLA opcode decoder (`ADDI`, `XORI`, `SW`, `EBREAK`) + physical `HALT` copper-bulb latch & `HALT_LAMP` at `(74, 2, 0)` blocking all subsequent instructions.
- **Stage 4**: 4-bit `waxed_copper_bulb` register `x1[0..3]` at `(77 + 9*i, 1, 159)` with real redstone Load (`ADDI`) & Bitwise XOR (`XORI`) ALU PLA.
- **Stage 5**: 4-to-16 MMIO plot decoder PLA driving a visible 4×4 `waxed_copper_bulb` display wall framed in `black_concrete` (`x = 181..189, y = 1..9, z = 136`, pixels at `(182 + 2*px, 2 + 2*(3 - py), 136)`).
- Verified in `synth/tests/live_redstone_exec.rs`: Program A executes purely in `mc-tick` to draw the Main Diagonal + light `HALT_LAMP` (blocking a trailing poison `SW`), then **only** the 320 copper-bulb IMEM bits are reflashed to Program B on the exact same `.schem` and pure `mc-tick` execution draws the Anti-Diagonal via real redstone `XORI` ALU math.
