# Binary32 MMIO engine

Run from the Nucleation workspace root.

```sh
cargo run --release -p nucleation-hdl --features mc-tick --example fpu_ieee754 -- --compute --smoke --export FP32-Compute.schem --panel FP32-Compute.js
```

## Placement passes

- `--compute-baseline` uses the generic compact placer on ten compute macros and 18 internal nets.
- `--compute` uses the same graph with an FPU-specific folded topology. The two 32-bit operand trunks feed a bank of execution units. Mirroring the register file and RHS selector lets data flow back from the result collector. The planner fits MMIO against the multiplier's actual edge and packs the single-input units against the occupied rows. Bit positions stay on a two-block vertical pitch.
- `--control` solves the nine remaining macros and their 24 internal nets separately. The current placement is a long linear strip. The 30 nets crossing the partition are retained in the split and have no physical connections between exports. The two partial schematics cannot yet be stacked to form a working processor.
- Omit layer options for the integrated FPU with its own placement. Use `--drc` for layout checks, `--smoke` for eight physical cases, or `--verify` for the longer physical suite. With no arguments the example runs a software microcode benchmark.

| Compute layer | Generic compact | Folded |
|---|---:|---:|
| X × Y × Z | 302 × 89 × 331 | 175 × 85 × 282 |
| XZ footprint | 99,962 | 49,350 |
| Macro blocks | 215,304 | 215,304 |
| Additional routing blocks | 157,334 | 73,436 |
| Total non-air blocks | 372,638 | 288,740 |

The density heuristic counts comparators and redstone torches per XZ area and tracks the RMS distance of those components from their centroid. Dust and repeaters make no contribution, so repeater-based storage is undercounted. Pin alignment, actual routed size, delay and crosstalk checks are separate. The folded topology is a relative placement template with fixed bridge positions. Changing the width or port arrangement needs a new routing check.

## Studio

Load the exported schematic and run the matching generated panel script in the same workspace. Coordinates are specific to that export. Initialize the simulation with the following MCP code after loading or restarting Studio.

```js
return nuc.sim.load({generated_board:true, settle_ticks:2000});
```

Use this path only for generated circuits without entities or block entities. Ordinary schematic imports may need saved inventory and comparator data.

**Compute layer** — Select a micro-op and press **Execute → R3**. The panel supplies external control, loads R1 and R2 through the shared input bus, samples the writeback bus and reads R3 independently from both ports. Shift counts use the low five bits of R2. The smoke suite compares 11 operations on five operand pairs against independent integer results. The panel's agreement light checks the two register copies against the physical bus.

**Integrated FPU** — Write binary32 A at `0x110`, B at `0x114`, then command 0–7 at `0x118` for add, subtract, multiply, divide, exp, log, sin or cos. Read DONE at `0x11c` and the result at `0x118`. The driver decodes addresses and issues synchronous start. Keep inputs stable for the single outstanding command. **Start** initializes the request, **+10** advances at most ten clock edges, and **Probe** reads the state. One clock period is 700 game ticks. The software reference tests use nearest-even rounding, canonical quiet NaNs and a one-ULP tolerance for the four transcendental operations. There are no exception flags or selectable rounding modes.
