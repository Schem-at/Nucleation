# Binary32 multiplier

Build the three Sponge schematics and their Studio panels from the workspace root.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example fp32_mul -- ./exports
cargo test --release -p nucleation-hdl --features mc-tick --test fp32_mul --lib
```

Each generated JavaScript file contains the pin coordinates for its matching schematic. Load the schematic, run the script in the same Studio workspace, then initialize the generated redstone board with `return nuc.sim.load({generated_board:true, settle_ticks:1500})`. Use **Multiply** to drive the levers and read the output dust. The panel also checks the intermediate 48-bit result against a reference.

| HDL builder | Inputs | Output | Timing |
|---|---|---|---|
| `Mul24::new().build()?` | `a`, `b` unsigned 24-bit | `product` unsigned 48-bit | 166 game ticks of latency, 6 game ticks between words |
| `Fp32Mul::new().build()?` | `a`, `b` binary32 | `y` binary32 | Hold both words until the board settles |
| `Fp32Mul::new().synchronized()?` | `a`, `b` binary32 | `y` binary32 | Six-tick pulses, 416 game ticks of latency, tested 400 game ticks between launches |

Use `.tile()?` for physical geometry or `.simulator()?` for structural simulation. Bus indices start at the least significant bit. The structural simulator models the arithmetic. Use mc-tick on the physical tile to check pulse timing.

## Pulse interface

`FP32-Mul` includes capture and output gating. `FP32-Mul-Core` is the combinational version, and `Mul24-Wide` is the unsigned significand multiplier. Use the matching panel for each schematic.

Start with A and B at zero. Present both words simultaneously for six game ticks and return them to zero. Read the result on ticks 416 through 421 inclusive, counting the first game tick after launch as tick 1. Leave 400 game ticks between launches. Two zero inputs leave the board idle and give zero. There is no separate valid pin. Use **Pulse 6 gt** to run one transaction in Studio and check the output on every tick through tick 434. **Multiply** holds the inputs until the whole board settles.

A matched OR of both words triggers a folded delay line beside the input bank. The magenta feedback loops hold each bit during computation. A light blue timing line runs underneath the board to matched gates on all 32 output bits. The internal datapath still settles at different times. Only the standalone 24-bit multiplier supports a new word every six game ticks.

### Port map

All three binary32 buses use two-block vertical pitch, with bit 0 at the bottom and bit 31 at the top. These are schematic coordinates for bit i.

| Bus | FP32-Mul | FP32-Mul-Core |
|---|---|---|
| A | (21, 5 + 2i, 0) | (21, 5 + 2i, 0) |
| B | (7, 5 + 2i, 0) | (7, 5 + 2i, 0) |
| Y | (104, 67 + 2i, 230) | (104, 67 + 2i, 211) |

## FP32-Mul

Try `1.5` times `-2.5` for `0xc0700000` or use raw hexadecimal words to control the input fields exactly. The blue and cyan banks collect the operand bits. The exponent OR supplies the implicit bit for each significand. The blue and cyan rails carry both exponents on two-block centers. The sign XOR and the two NaN checks sit beside the inputs. Only their combined flags and the special-exponent flag travel to the detector. The full product feeds a six-stage barrel shifter. Its top 25 bits also feed the leading-one detector. The result connects directly to a register at two-block vertical pitch.

### Reading the physical board

| Color | Function |
|---|---|
| Blue and glass diagonals | Shift and bypass paths in the even and odd banks |
| Yellow | Shift selects, local inverters and carry cancellation |
| Red | Discarded-bit OR lines, one per stage |
| Orange | Product taps and leading-one detector |
| Purple | Exponent adders and overflow detection |
| Lime | Merged lanes and the two incrementers |
| Pink and green | Operand classification and final result selection |
| Magenta and light blue | Input feedback and pulse timing on FP32-Mul |

The shifter pads the product with a zero below bit 0, then shifts by 32, 16, 8, 4, 2 and 1 in descending order. At a stage of size d, the remaining stages can shift by at most d − 1 more bits. Keeping just the lowest 24 + d − 1 lanes, capped at the input width, gives successive widths of 49, 39, 31, 27, 25 and 24. The last 24 lanes hold the fraction and guard bit. A stage contributes to sticky only when selected.

Use **Sticky rounds up** for a 32-bit shift with both guard and sticky set. The fraction changes from `0x00e21a` to `0x00e21b`. The two halfway presets have guard set and sticky clear. The retained low bit then determines the rounding direction. `Fp32Mul::shift_probes()` returns the same physical contacts the panel reads. For zeros, NaNs, infinities and very large underflows, the final selection logic can override the shifted fraction.

### Exponent and rounding paths

1. A descending OR detects zero on each raw exponent bus. An isolated tap injects a one into bit zero for that operand. The raw exponent still determines whether the significand gets a hidden bit.
2. A nine-bit carry-cancel adder computes the effective exponent sum S. A ten-bit adder subtracts 152. Complementing its output gives the subnormal shift distance 151 − S.
3. Twelve pairs cover product bits 23 through 46. Bit 47 occupies the top cell alone. A descending OR blocks every pair below the first nonzero one. The winning pair drives the complement of its index onto four shared columns. Its higher input suppresses bit zero. Together these give the five low bits of the 32-bit leading-zero count. An empty slice drives only bit five.
4. The third carry-cancel adder combines S − 152, the leading position and a carry-in of one. Its high bit signals underflow before the nine-bit incrementer restores the exponent. Eight glass risers carry the exponent bits in parallel to the output mask.
5. One 31-bit incrementer rounds the packed magnitude. Its glass stair accumulates the condition that a lower bit was zero. The carry therefore reaches the exponent only when all 23 fraction bits are set and the rounding decision requests an increment. The sign bypasses the carry entirely. The NaN override connects to fraction bit 22.

`Fp32Mul::exponent_probes()` exposes both raw and effective exponent buses, their sum, the bias adder output, the leading-zero count and the normalized exponent minus one. The Studio reference check samples all eight buses as well as the shift probes and final word. A leading position of **none** means product bits 23 through 47 are all zero.

### Control circuits

The original controller used 70 logical gates. Three of them needed a second physical site. This inventory counts both sites for each split gate. The gate numbers refer to the old controller, so they can be matched to earlier routing reports.

| Former gates | Sites | Function | Physical implementation |
|---|---:|---|---|
| g1–g4 | 4 | Classify both operands | A subtract comparator per operand suppresses the fraction OR when that exponent is finite. The two outputs combine into one NaN flag. |
| g5–g10 | 6 | Recover leading position | The CLZ empty flag goes straight to the masks. Five low bits share a bus to the adder and shift selectors. Only the adder branch inverts them. |
| g11–g24 | 14 | Subnormal distance and large underflow | Each distance bit feeds its selector directly. A separate two-bit test detects a shift of at least 64. |
| g25–g30 | 6 | Choose shift distance | Five pairs of NOR strips share a vertical subnormal signal at two-block pitch. Only a subnormal can request the 32-bit stage. |
| g31–g42 | 13 | Sticky and rounding | Six comparator gates beside the shift stages inject into one red collector. The lime strips combine sticky with odd, guard and the fraction mask. |
| g43–g59 | 17 | Exponent overflow | One rising OR collects missing bits of the low byte. Invert it and combine with bit 8, then suppress negative exponents once. |
| g60–g70 | 13 | Invalid, sign and output masks | The empty-product tap detects infinity times zero when either exponent is 255. A subtract comparator suppresses the sign XOR for NaNs. Shared lines clear the fraction, inhibit the exponent, force exponent 255 or hold the incrementer. |

### Following the layout

Use tile coordinates below. Add (3, 5, 64) for FP32-Mul or (3, 5, 51) for FP32-Mul-Core.

1. The two full input words stand at x = 18 and 4, z = −64 with pulse capture or −51 without. The upper nine lanes carry the exponents and signs. B turns around the west edge into the second core input.
2. The blue lanes leave the product bus at z = 10. The six muxes are at z = 55, 82, 100, 115, 127 and 139. Each stage starts three blocks after the previous mux. The yellow refresh columns face back toward that stage’s inputs to leave room for the following discard taps.
3. The bias bus climbs 30 blocks on separate even and odd stairs. The orange count lines descend to y = 30–38 at x = 114. The adder taps them at z = 60 and the selectors at z = 64. The normalization adder starts at z = 100 with its low bit at y = 30. The purple overflow detector starts at (108, 30, 136). The eight exponent risers climb 78 blocks at x = 112–114, z = 109–132. The gap at z = 118 carries the underflow signal.
4. The orange count lines turn at x = 116 and the purple distance lines approach from z = 86. The yellow selectors now span x = 116–124 at y = 30–40. One subnormal control climbs at z = 82. The four lower selects run along x = 124, turn at their own mux and cross below the adder at y = 20, 22, 24 and 26. The 16-bit and 32-bit controls head back along x = 124 and 126 respectively.
5. Each red discard gate taps the existing select tower at x = 94, y = 60. A subtract comparator blocks the discarded bits when the stage is bypassed. Follow the sticky collector at x = 101, y = 60 from z = 55 to 139. Only this combined signal travels to the guard and odd-bit logic.
6. The sign XOR sits at x = 29 and the NaN checks at x = 77. The three pink tracks follow x = 115 at y = 48, 50 and 52. The special-exponent flag branches at z = 70 to detect invalid products and continues to z = 106 for exponent saturation. The two green mask risers start at y = 66, z = 136 and 148.
7. The pink risers start at y = 64 beside the final incrementer. The quiet-NaN flag rises at z = 157 to bit 22 and the sign rises at z = 160 to bit 31. Their probe contacts are (104, 106, 157) and (104, 124, 160). Both feed the packed word before the optional output gates.

Two reductions depend on the binary32 input range. For an effective exponent sum S, the biased value S − 152 is at least −150. On the subnormal path, bits 7 and 6 of this negative value are both high exactly when it is at least −64. Smaller values need a shift of 64 or more, so the low six shift bits alone would wrap. Also, if product bits 23 through 47 are empty, either an operand is zero or both operands lack a hidden bit. Then S is at most 256, which rules out finite overflow.

Use `Fp32Mul::shift_stage_probes()` to sample the six intermediate words. Index 5 is the first stage and index 0 is the final window. The physical test checks every stage before rounding and masking.

The Studio panel reads ten physical contacts through `Fp32Mul::control_probes()`. **Active control lines** lists the ones that are high. The reference check covers every contact, including masked intermediate results.

| Line | High means |
|---|---|
| `sticky` | At least one selected stage discarded a set bit below guard. |
| `sub`, `tiny` | Use the subnormal distance, or that distance exceeds 63, respectively. |
| `overflow` | The unrounded normalized exponent reaches 255. A rounding carry can separately cause overflow. |
| `clear`, `hold` | Discard the fraction, or suppress the rounding increment, respectively. |
| `inhibit`, `saturate` | Suppress the ordinary exponent, or force all exponent bits high, respectively. |
| `nan`, `sign` | Set the quiet NaN bit, or set the final sign bit, respectively. |

| Measure | Shared controls | Paired detector | Compact controls | Local flag gates |
|---|---:|---:|---:|---:|
| X × Y × Z | 146 × 132 × 189 | 146 × 132 × 189 | 139 × 132 × 189 | 139 × 132 × 189 |
| Non-air blocks | 191,436 | 189,758 | 189,062 | 187,992 |
| Dust | 74,597 | 73,891 | 73,573 | 73,096 |
| Repeaters | 15,958 | 15,846 | 15,816 | 15,764 |

The detector and its output lines account for 2,468 blocks, down from 3,842 with the general 32-bit counter. The eight exponent risers occupy 24 blocks along Z, down from 43. Moving the flag gates reduced the block count at x ≥ 118 from 4,456 to 2,622. Across the full board the net saving was 1,070 blocks. The rear output bus retains its two-block pitch. Load the panel exported alongside this layout to pick up the new probes.

| Revision | X × Y × Z | Non-air blocks |
|---|---|---:|
| Local flag gates | 139 × 132 × 189 | 187,992 |
| Relocated selectors | 139 × 132 × 189 | 187,714 |
| Aligned operand columns, FP32-Mul-Core | 139 × 132 × 212 | 192,686 |
| Capture and output gates, FP32-Mul | 139 × 132 × 231 | 199,094 |

The selector move removed 278 blocks and 14 repeaters from the region x ≥ 94, z ≥ 46. The extra depth comes from aligning the input columns and adding physical pulse timing. The output gates extend the rear face by six blocks.
