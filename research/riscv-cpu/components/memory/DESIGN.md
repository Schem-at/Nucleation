# ASTRA word memories

`build_imem(n)` and `build_dmem(n)` accept 1 through `DEFAULT_WORDS` (2,048).
Use an 11-bit **word** address. Absent words read zero and have no latch.
All counts include supports, levers, decoders, adapters and output buffers.

| Tile | Words | X × Y × Z | Placed blocks | Blocks/bit | Read gt | Write to readback gt |
|---|---:|---|---:|---:|---:|---:|
| IMEM | 2,048 | 701 × 109 × 575 | 2,398,290 | 36.60 | 224 | — |
| DMEM | 2,048 | 715 × 109 × 575 | 4,549,452 | 69.42 | 224 | 228 |
| imem_demo.schem | 8 | 205 × 109 × 127 | 31,890 | 124.57 | 106 | — |
| dmem_demo.schem | 8 | 219 × 109 × 127 | 54,048 | 211.13 | 106 | 110 |

## Pins and operation

Local coordinates start at (0, 0, 0). X points east and Z south. Let
`R = min(n,64)`, `C = ceil(n/64)` and `A = 0` for IMEM or `14` for DMEM.
Vectors are LSB first. Each input is a floor lever driving the next repeater.
For integration replace the lever with a driver at that coordinate. The
eastbound output repeater has state `facing=west` and supplies 0 or 15.

| Port | Tile | Index | (X, Y, Z) | Signal direction |
|---|---|---|---|---|
| addr | Both | b = 0…10 | (A + 2b, 1, 0) | +Z |
| we_mask | DMEM | j = 0…3 | (2 + 2j, 1, 0) | +Z |
| we | DMEM | 0 | (10, 1, 0) | +Z |
| clk | DMEM | 0 | (12, 1, 0) | +Z |
| wdata | DMEM | b = 0…31 | (0, 10 + 2b, 10) | +X |
| rdata | Both | b = 0…31 | (204 + A + 16(C−1), 46 + 2b, 70 + 8(R−1)) | +X |

Load the complete tile with block updates enabled and all levers off. Let
placement settle before use. Keep the whole circuit ticking. Read latency
`L = 2 × (48 + C + floor(R/2))` gt starts at the address change. Hold that
address through sampling. For a write, select the address, wait for the read,
then present data, mask and `we=1` at least 8 gt before raising `clk`. Pulse
high for 8 gt. Keep the other inputs stable through readback at `L + 4` gt
from the rising edge. The latch is transparent while selected and unlocked.
Lane j writes bits 8j through 8j+7. A zero mask or low we preserves the word.
The tests leave 8 gt after sampling before changing address.

## Geometry and timing

The low six address bits select a row and the high five select a column.
Each rail steps over a one-tick repeater or wall torch that emits a mismatch.
Dust ORs the mismatches. At every crossing the row mismatch and inverted
column select power one block, driving a two-torch riser. A second column
decoder includes inverted clock, enable and local byte mask for writes.
Each byte occupies a separate deck. Glass zigzags distribute one inhibit
signal up 14 steps, where strength 1 still drives the eighth side repeater.

A lit waxed bulb supplies the ROM bit. RAM uses a side-locked data repeater
and a forward buffer. In both cases a subtract comparator receives 15 on
its side for every unselected word. A repeater isolates each result before
the shared Z bus and the final X bus. Compare the [ORE vertical decoder
example](https://discourse.openredstone.org/t/builder-application-minemaniac300/3285)
and [comparator operation](https://minecraft.wiki/w/Redstone_Comparator).
The layout uses the lock principle in `crates/nucleation-hdl/src/seq.rs`
and the sequential test in `crates/mc-lab/src/simd_batch.rs`. The binary
interface avoids analog redcoder conversion and inventory NBT.

In redstone ticks, with zero-based column c, row r and byte j, the local read
buffer changes after `28 + c + floor(r/2) + 2j`. The collectors add
`1 + floor(R/2) − floor(r/2) + C − c`. The output adapter adds `19 − 2j`,
including the final repeater. This cancels all three position terms.
The RAM latch and buffer add two redstone ticks on write. One redstone tick
equals two game ticks.

## Flash and verification

Call `flash_imem(&mut tile.blocks, &words)` or `flash_dmem` before placement.
Each clears any unused tail. For word w and bit b, `flash_point` gives
`(B + 16 floor(w/64), 10 + 28 floor(b/8) + 2(b mod 8), 64 + 8(w mod 64))`.
B is 100 for a ROM bulb's `lit` flag and 113 for a locked RAM repeater's
`powered` flag. Reload and recompile after editing. Run
`cargo run --example export` here to regenerate the two Sponge schematics.

The generator rejects overlaps and dust coupling across labeled nets.
Tests also check supports, pin pitch, and directed dust reach from physical
drivers. They drive levers and compare all output strengths every game tick.
The local APIs are `mc_tick::Simulation` and `mc_tick_jit::NativeTickGraph`.
Compact tests run both in lockstep, including ROM reflashing. Full tests
settle in Simulation, compile the entire block circuit into TickGraph and
scan every word in NativeTickGraph. The native backend uses its 2,048-node
eager budget on large banks and promotes hot chunks lazily. Cold gates use
the backend's host path. Eager compilation of all 403,600 active RAM nodes
exceeded the backend's fixed 16 MiB code arena. No RAM or ROM operation
uses host-side memory emulation. See also the [MCHPRS Redpiler graph
model](https://github.com/MCHPR/MCHPRS/blob/master/docs/Redpiler.md).
