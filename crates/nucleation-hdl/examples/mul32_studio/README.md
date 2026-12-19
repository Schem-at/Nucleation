# MUL32 physical comparison

Run from the repository root.

```sh
cargo run --release -p nucleation-hdl --example mul32_studio -- ./mul32-exports
cargo test --release -p nucleation-hdl --features mc-tick --test folded_mul32 --test mul32_phys --test mul32_sync -- --nocapture
```

The exporter writes four matching schematic and panel pairs. Load a schematic in a fresh Studio workspace and run its matching JS file there. Initialize the physical simulator with `return nuc.sim.load({generated_board:true,settle_ticks:500});` after import or a server restart. The comparison contains the original on the left and the folded tile on the right.

**Multiply** applies both operands and the enable signal at the same simulated tick. The panel samples every two game ticks for 240 ticks. Last change measures the final observed transition on the output bus. The paired test instead measures time until the entire simulator is quiet. Both depend on the previous input. The panel reads the physical outputs and uses Math.imul as an independent check.

## Integration

`FoldedMul32::new().build()?.tile()?` exposes two little-endian 32-bit operands, one enable and a gated low 32-bit result. The original `Mul32` stays available. Use the exported port coordinates when routing, since the two layouts have different contacts.

The folded front end distributes A diagonally and decodes B in radix four. Each of the first four compressors turns its second full adder south. The two following banks face one another, shortening the route for the upper terms. The final compressor and adder run north and the enable comes in below the gate. Blue and cyan mark the input paths, purple the partial products, orange and yellow the intermediate reductions, and lime the final reduction and adder.

The tile occupies 76 × 68 × 128 blocks in X, Y and Z. Place parallel copies at `FoldedMul32::PITCH_Z` (129 blocks), leaving one row of air for isolation. A physical regression drives both copies simultaneously. This is a combinational multiplier. Hold inputs steady for the required settling interval before sampling. The measured maximum applies only to the sampled transitions.

## Six-game-tick pipeline

Use `FoldedMul32::new().synchronized()?.tile()?` or import **Mul32-Sync** with its matching panel. The layout is 75 × 68 × 127 blocks. Connect via the exported ports because all three input banks have moved. Drive A, B and enable together and hold them for at least six game ticks. The low 32 bits of their product appear 150 game ticks later, gated by that word's enable. A six-tick input starting at tick 0 followed by zeros gives Y on ticks 150 through 155. At tick 156 the next word takes over. Equal consecutive products leave Y steady. With no bubbles there are 25 words in flight.

- **6 gt pulse** checks the entire output trace against the expected product, including quiet time.
- **Burst × 5** follows the selected inputs with a carry case, a disabled word, all ones on Y and 3 × 7. This catches merging of successive pulses.
- **Trace stage** tests the bank selected in the drop-down. The panel measures its idle and held levels and compares each lane with a six-tick pulse at its scheduled phase. The first failing coordinate is in imported schematic space. The activity word packs probes in listed order, including only the active slices of a bank. Skew is measured relative to the schedule. Internal stages deliberately have different arrival times. Always check the arithmetic separately, since a dead gate could also give the wrong held reference.

The digital paths use one- and two-redstone-tick repeaters. A three-redstone-tick delay on a single repeater can merge signals separated by six game ticks. At each compressor, the generate term waits for the matching parity inhibit, and the two carry sources reach their wired OR together. The final adder separates successive carry segments with solid riser caps. The enable path shares its delay across all 32 bits below the compute layer. The timing tests use the physical mc-tick simulator. The tested patterns cover representative transitions and do not exhaust every pair of 32-bit words.

## Reusing the diagnostics

With the mc-tick feature, `verify::pulse::sample` reads a digital bus of up to 64 points. Pass consecutive samples including the launch tick to `analyze` with idle and active words, the expected rise and width. `vcd` exports the same capture for a waveform viewer. A displayed nanosecond represents one game tick. For multiple internal points, `characterize` takes named coordinates and scheduled arrival ticks, measures steady references and returns divergences sorted by their first failing tick. See `tests/mul32_sync.rs` for a complete example using `FoldedMul32::sync_probes()`.

For a side-by-side waveform capture, run the following from the repository root. The arguments are A, B, width in game ticks and the output directory. Enable stays high on both boards. The command reports glitches and writes one VCD per multiplier, comparing both with the same 150 gt timing contract. Only the synchronized board must meet that contract for the command to succeed.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example mul32_pulse -- 3 7 6 ./mul32-exports
```
