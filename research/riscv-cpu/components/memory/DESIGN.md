# ASTRA addressable memories

`build_imem(n)` and `build_dmem(n)` take 1 through `DEFAULT_WORDS` (2,048)
32-bit words. The 11-bit address is a word index. An absent word reads
zero and has no storage cell. The names and widths of all ports are unchanged.
Use the emitted pin coordinates and `flash_point` for the new layouts.

## Measurements

All sizes include the decoders, timing compensation, supports and interface.
Counts include every non-air block. The two smaller banks use the actual
`teapot_live` images. The full ROM uses the deterministic sweep image.

| Tile | Words | X × Y × Z | Volume | Blocks | Blocks/bit | Read gt | Clock to readback gt |
|---|---:|---|---:|---:|---:|---:|---:|
| IMEM | 512 | 66 × 84 × 166 | 920,304 | 105,188 | 6.42 | 106 | — |
| IMEM | 2,048 | 194 × 84 × 166 | 2,705,136 | 406,038 | 6.20 | 122 | — |
| DMEM | 256 | 122 × 112 × 103 | 1,407,392 | 323,034 | 39.43 | 104 | 106 |
| DMEM | 2,048 | 202 × 112 × 311 | 7,036,064 | 2,143,002 | 32.70 | 152 | 154 |
| DMEM | 1,502 | 202 × 112 × 241 | 5,452,384 | 1,612,010 | 33.54 | 140 | 142 |
| imem_demo.schem | 8 | 49 × 84 × 82 | 337,512 | 8,477 | 33.11 | 90 | — |
| dmem_demo.schem | 8 | 114 × 112 × 68 | 868,224 | 37,182 | 145.24 | 92 | 94 |

**All four target configurations still exceed the requested limits.**
The blank 2,048-word ROM has 356,300 blocks and the all-ones image has
454,604. In RAM the latch, read comparator, two side repeaters and their
supports, target and output block cost ten blocks per bit. The two vertical
inhibit paths, horizontal buses, address decoding and port wiring account
for the rest.

| Tile | Volume reduction from `25136106` | Blocks then → now | Read gt then → now | Requested X × Y × Z | Requested blocks | Requested read gt |
|---|---:|---:|---:|---|---:|---:|
| IMEM 512 | 38.2% | 134,868 → 105,188 | 106 → 106 | 60 × 72 × 56 | <70,000 | ≤80 |
| IMEM 2,048 | 14.8% | 497,202 → 406,038 | 122 → 122 | 100 × 80 × 96 | <260,000 | ≤96 |
| DMEM 256 | 74.3% | 374,974 → 323,034 | 134 → 104 | 70 × 72 × 64 | <140,000 | ≤90 |
| DMEM 2,048 | 26.9% | 2,430,542 → 2,143,002 | 158 → 152 | 120 × 96 × 120 | <750,000 | ≤115 |

With 512 instruction words and 256 data words the CPU builder reports
935 × 308 × 601 and 2,451,750 blocks. Its backplane uses the north edge
of the deeper memory to position the PC operand wire. In a 152-deep
prototype that wire missed the ALU input junction. The first JAL at
PC 0x4c went to 0x54c instead of 0x598. The ROM address feeds now leave
space for that junction. The data pins also meet at a common height so
the backplane can reach the store aligner without a long descent.

## Storage and flashing

A [comparator loop](https://forum.openredstone.org/thread-8795.html)
can retain a four-bit signal strength. A random-access bank would also
need to gate reads, clear and replace the value on writes and distribute
the exact strength. [Analog transmission](https://minecraft.wiki/w/Redstone_circuits/Transmission)
requires preserving intermediate levels across the bus. The existing
CPU flasher in [cpu.rs](../../src/cpu.rs) edits a separate `powered`
property for every RAM bit. The simulator keeps comparator strength
[separately from block state](../../../../crates/mc-tick/src/components.rs).
The folded binary layout preserves direct flashing and uses subtract
comparators for read isolation. It does not implement hex storage.

Use `flash_imem` or `flash_dmem` on the emitted map before placement.
Both clear words past the image. Neither needs NBT. Reload and recompile
after editing. Place with updates enabled and let the tile settle with
the levers off. Keep the whole tile ticking.

**ROM.** Column c = w / 64 and row r = w mod 64. Four adjacent torch
towers begin at different heights. The inner two use the space under the
outer two for their select repeaters. Each tower drives a halfword on
each side. Groups of three towers reverse the middle tower's bit order
between east and west, so four longitudinal buses collect six halfwords.
The upper halfword climbs 32 blocks in the gaps between the lower buses.
Five delay stages equalize the tower heights.

A one adds a wall torch for even b or a repeater on glass for odd b.
The tap polarities cancel the alternating tower phase. Each costs 2 gt.
A zero leaves the tap and floor empty. The CPU can therefore patch
either side independently using [imem_ones](../../src/parts.rs).

**RAM.** Column c = (w / 16) mod 32 and row r = (w mod 16) + 16(w / 512).
The first 256 words occupy a 16 × 16 array. Further columns fill the
first 512 words, then the array grows in 16-row strips. The capacity
never changes the position of an existing word. Each of four 28-block
decks holds one byte. Neighboring columns face opposite ways to share
write and read buses.

A target redirects write dust into a
[side-locked repeater](https://minecraft.wiki/w/Redstone_Repeater#Signal_locking).
It drives the subtract comparator directly. A read inhibit of 15 cancels
the latch output. A separate inhibit keeps the latch locked unless its
address, mask, clock and write enable all match. Each pair of upright
torch chains drives eight levels. Alternate slices use a wall torch to
invert the complementary phase and move one block north. Glass under
the next side repeater prevents upward bleed. The initial inhibit states
protect flashed latches while the array settles.

## Interface and timing

All vectors are active high and LSB first. Replace the floor levers with
drivers at the specified coordinates. Output repeaters deliver 0 or 15.
Directions describe signal travel. Division rounds down. R and C are
one plus the largest physical row and column indices used by the tile.

| Tile | Pin | Local (X,Y,Z) | Direction |
|---|---|---|---|
| IMEM | addr[b], b = 0…10 | (2b, 1, 0) | +Z |
| IMEM | rdata[b], b = 0…31 | (max(47, Xr(C−1)+2)+1, 21+2b, Zr(R−1)+32) | +X |
| DMEM | addr[b], b = 0…10 | (14+2b, 1, 0) | +Z |
| DMEM | we_mask[j], j = 0…3 | (2j, 1, 0) | +Z |
| DMEM | we, clk | (10, 1, 0), (12, 1, 0) | +Z |
| DMEM | wdata[b], b = 0…31 | (113, 49+2b, 0) | −X |
| DMEM | rdata[b], b = 0…31 | (max(89, 48+10q)−79, 49+2b, Zd(R−1)+7) | −X |

* Xr(c) = 25 + 16(c / 3) + 4(c mod 3)
* Zr(r) = 40 + 6(r / 4) + (r mod 4)
* Zd(r) = 30 + 4r + r / 3
* q = (C−1) / 2

A group farther into the array adds a repeater on selection and removes
one from the return path. ROM read latency is
`2 × (44 + max(1, (C−1)/3) + (R−1)/8)` gt. RAM read latency is
`2 × (40 + max(4, q) + (R−1)/3)` gt. The output stream follows the input
addresses with this fixed delay, including reads issued 8 gt apart.

For a store, select the address and wait for readout. Present data, mask
and we high for 8 gt before pulsing clk high for 8 gt. Keep the other pins
stable through readback at `latency_gt + 2` from the rising edge. The
latch is transparent during its local unlock pulse. Mask bit j writes
bits 8j through 8j+7. Low we or mask zero preserves the word.

## Verification

Run `cargo run --example export` here to regenerate the two demos.
Run `cargo test` and `cargo clippy -- -D warnings` in this directory.

Construction rejects overlaps and coupling between labeled dust nets.
Tests check pin pitch, supports, upward bleed and signal reach. The
all-ones ROM is checked separately because a sparse ROM can omit every
driver on an initial collector segment.

Every bench runs `mc_tick::Simulation` and Cranelift `NativeTickGraph`
in lockstep and compares all outputs on every tick. Large benches use
the backend's 2,048-node eager budget with lazy hot chunk promotion.
Cold gates use its host path. Tests sweep both 2,048-word banks, issue
64-read bursts, cover all masks, reflash both real `teapot_live` images
over all ones, check a partial 1,502-word bank and reload both demos.

The parent CPU plan tests and `dl03_mem_bytes` passed. A run of the
parent `teapot_live` test with captures redirected to a temporary
directory verified all 16 screens and register snapshots, 1,241 GPU
stores and the 356 stores covered by the emulator trace. These are
simulator results. The parent CPU schematic files predate these layouts.
