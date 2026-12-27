# ASTRA addressable memories

`build_imem(n)` and `build_dmem(n)` take 1 through `DEFAULT_WORDS` (2,048)
32-bit words. The 11-bit address is a **word index**. An absent word reads
zero and has no storage cell. The API is unchanged. Pin locations and RAM
readback timing have changed.

| Tile | Words | X × Y × Z | Blocks | Blocks/bit | Read gt | Clock to readback gt |
|---|---:|---|---:|---:|---:|---:|
| IMEM, test image | 2,048 | 196 × 88 × 184 | 497,202 | 7.59 | 122 | — |
| IMEM, all ones | 2,048 | 196 × 88 × 184 | 545,768 | 8.33 | 122 | — |
| DMEM | 2,048 | 243 × 125 × 317 | 2,430,542 | 37.09 | 158 | 160 |
| DMEM, teapot_fast capacity | 1,502 | 195 × 125 × 317 | 1,818,766 | 37.84 | 150 | 152 |
| imem_demo.schem | 8 | 66 × 88 × 44 | 8,481 | 33.13 | 84 | — |
| dmem_demo.schem | 8 | 138 × 125 × 74 | 45,218 | 176.63 | 96 | 98 |

Counts include all non-air blocks. The two full banks with the test image
use 57.9% fewer blocks than the previous 6,947,742. ROM meets the 10-block
budget even fully populated. Its Z extent and latency exceed the requested
limits. RAM exceeds the block, X, Z and latency limits. Its two 15-dust
risers, supports and sixteen side repeaters alone cost 11.5 blocks per bit.
The storage and read path adds another seven before routing or decoding.

## Integration

Place with updates enabled, keep the whole tile ticking and let it settle
with levers off. Vectors are LSB first, active high. Replace the floor
levers at the specified coordinates with drivers for integration. Output
repeaters supply 0 or 15. Directions describe signal travel.

For capacity n, let `R = min(n,64)`, `C = ceil(n/64)`, `q = floor((C-1)/2)`
and `a = max(106,62+12q)`. Division below rounds down. Brackets around a
condition mean one if true and zero otherwise.

| Tile | Pin | Local (X,Y,Z) | Direction |
|---|---|---|---|
| IMEM | addr[b], b = 0…10 | (2b, 3, 0) | +Z |
| IMEM | rdata[b], b = 0…31 | (Xr(2q)+33, 25+2b, Zr(R−1)+3) | +X |
| DMEM | addr[b], b = 0…10 | (14+2b, 1, 0) | +Z |
| DMEM | we_mask[j], j = 0…3 | (2j, 1, 0) | +Z |
| DMEM | we, clk | (10, 1, 0), (12, 1, 0) | +Z |
| DMEM | wdata[b], b = 0…31 | (137, 14+2b, 0) | −X |
| DMEM | rdata[b], b = 0…31 | (a−105, 62+2b, Zd(R−1)+7) | −X |

* `Xr(c) = 32 + 4c + c/3 + [c mod 6 = 2]`
* `Zr(r) = 24 + 5(r/2) + (r mod 2)`
* `Zd(r) = 36 + 4r + r/3`

Read latency starts at the simultaneous input change. For ROM define
`S(c) = 2(c/6) + [c mod 6 ≥ 2]`. Read latency is
`2 × (41 + S(C−1) + (R−1)/6)` gt. For RAM it is
`2 × (42 + max(4, q+1) + (R−1)/3)` gt. Tests cover **64 reads issued
8 gt apart** with a fixed delayed output stream.

For a store select the address and wait for readout. Present data, mask
and we high for 8 gt before pulsing clk high for 8 gt. Keep the other pins
stable through readback at `latency_gt + 2` from the rising edge. The
latch is transparent during its local unlock pulse. Mask bit j writes
bits 8j through 8j+7. Low we or mask zero preserves the word.

## Physical layout and flashing

For word w let `c = w/64`, `r = w mod 64`. Separate binary decoders
collect row and column mismatches. Moving one group farther into either
array adds a repeater on selection and removes one from the return path.
Glass staircases distribute the address. The final adapters compensate
the remaining height-dependent delay.

**ROM.** Two 16-bit decks use vertical torch columns. Neighboring words
share a read line. Alternate rows enter from opposite sides at two heights.
Each one bit adds a wall torch for even b or a one-tick repeater on glass
for odd b. Their opposite polarities cancel the alternating tower phase.
Both taps take 2 gt. [Glass supports repeaters](https://minecraft.wiki/w/Redstone_Repeater)
and isolates the upward torch output. The patch site is
`(Xr(c) + (even c ? 1 : −1), 13+2b+12(b/16), Zr(r))`.
Zero leaves the site and its optional floor empty. The blank full array
has 447,464 blocks. A full reflash took about 11 ms in one optimized test.

**RAM.** Mirrored columns share longitudinal write and read buses. A target
redirects input dust into a [side-locked repeater](https://minecraft.wiki/w/Redstone_Repeater#Signal_locking).
The latch strongly powers a block read by a subtract comparator. The read
inhibit subtracts 15 from every unselected cell. A second decoder includes
clk, we and the local mask. Two heights of column wiring swap roles on
alternate columns. The latch site is
`(50+6c+(even c ? 2 : 4), 14+32(b/8)+2(b mod 8), Zd(r))`.
The flasher changes its powered state with the lock engaged.

Use `flash_imem` or `flash_dmem` on the emitted map before placement.
Each clears unused words. Neither needs NBT. Reload and recompile after
editing. Run `cargo run --example export` here to regenerate the demos.

## Verification

Construction rejects overlaps and dust coupling between labeled nets.
Tests check pin pitch, supports, upward bleed and directed signal reach.
The fully populated ROM is checked separately because a sparse ROM may
omit every driver on an initial collector segment. Compact banks run
`mc_tick::Simulation` and `mc_tick_jit::NativeTickGraph` in lockstep.
Full banks settle in Simulation and run the complete TickGraph through
NativeTickGraph with the backend's 2,048-node eager budget and lazy hot
chunk promotion. Cold gates use its host path. This avoids the backend's
16 MiB eager code arena limit. The tests sample every output every tick,
scan all 2,048 addresses, exercise all masks and verify both demo files.
The 1,502-word test uses synthetic data and checks the partial final column.
