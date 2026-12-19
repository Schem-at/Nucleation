# Nucleation HDL Data-Driven Tile, Generator & Router Reference

## Data-Driven Tiles & Dynamic Generators (`hdl.*`)
- `hdl.place_tile`: `{ name, cells?: [{ pos: [x,y,z], state, label? }], path?: string, normalize_origin?: boolean, inputs?: Record<string, P3[]>, outputs?: Record<string, P3[]>, origin?: P3, rotate_y?: 0|90|180|270, mirror_x?: boolean, mirror_z?: boolean }`
  - Places either an inline block array or any schematic file on disk (`.schem`, `.litematic`, `.schematic`, `.nbt`, `.snbt`) onto the HDL board.
  - Every cell defaults to label `"{name}.internal"` unless overridden by `cell.label`, preventing false internal crosstalk while still catching external collisions.
- `hdl.register_generator`: `{ name, description?, params_schema?, code }`
  - Validates JS syntax in QuickJS and stores the dynamic generator (persisted in `--state-dir`).
  - Generator code receives `params` and helper `cell(x, y, z, state, label?)`, and either returns `{ cells, inputs?, outputs? }` (or `{ path, inputs?, outputs? }`) directly OR defines `function generate(params) { ... }`.
- `hdl.list_generators`: `{}` -> `{ count, generators: [{ name, description, params_schema, updated_at_ms }] }`
- `hdl.get_generator`: `{ name }` -> full `GeneratorDef` including `code`
- `hdl.remove_generator`: `{ name }` -> `{ removed }`
- `hdl.generate`: `{ generator, name, params?, origin?, rotate_y?, mirror_x?, mirror_z? }`
  - Runs the registered JS generator with `params` and places the resulting tile at `origin`.

## Composition & Ports (`hdl.*`)
- `hdl.export_port`: `{ name, direction: "in"|"out", pins?: P3[], from_instance?: string, from_port?: string }`
  - Works on both HDL and schematic-backed workspaces so any workspace can expose named ports.
- `hdl.place_workspace`: `{ name, source_workspace, snapshot?, origin?, rotate_y?, mirror_x?, mirror_z?, normalize_origin?, inputs?, outputs?, include_instance_ports? }`
- `hdl.sync_workspace`: `{ instance, snapshot?, include_instance_ports? }`
- `hdl.pins`: `{}` -> `{ inputs, outputs, instances }`

## Routing & Board Primitives (`hdl.*`)
- `hdl.route_path`: `{ label, points: [[x,y,z], ...], first?: true, last?: true, span?: 14, taps?: P3[], source_strength?: number, last_dust?: false }`
- `hdl.route_bus`: `{ prefix, from: [[x,y,z], ...], to: [[x,y,z], ...], z_lane?: number, x_stub_out?: 2, x_stub_in?: -2, span?: 14, max_delay_gt?: number, max_skew_gt?: number, supports?: string[], slab_separators?: boolean }`
- `hdl.or_into`: `{ label, points: [[x,y,z], ...], target: [x,y,z] }`
- `hdl.glow_riser_up`: `{ label, x, z, y_lo, y_hi, entry_from, exit_to }`
- `hdl.glass_tower_up`: `{ label, x, z, y_lo, y_hi, entry_from, exit_to }`
- `hdl.spiral_drop_down`: `{ label, x, z, y_hi, y_lo, entry_from, exit_to }`
- `hdl.equalize_delay`: `{ start: [x,y,z], dx, dz, extra_gt }`
- `hdl.put_block`: `{ pos: [x,y,z], state, replace?: false, with_glass_floor?: false, label? }`
- `hdl.add_input`: `{ name, pos: [x,y,z] }`
- `hdl.drc`: `{ limit?: 50, include_internal?: false }`
- `hdl.timing`: `{ top_n?: 10 }`

## Terminal repeater audit

`hdl.audit_repeaters({test_levers?: P3[], keep?: P3[]})` checks isolated one-tick repeaters between incoming dust and a torch support. Supply empty coordinates for temporary floor levers adjacent to each unconnected input. Existing levers also participate. Use 1–10 total. Include timing-sensitive positions in `keep`. HDL pins are automatically protected.

The operation works on a private copy. It measures minimum active input power across all input words in Gray-code order, substitutes eligible dust cells together and compares every unchanged cell at rest. A mismatch fails the batch. Review `feeds` for signal strength and `replacements` for proposed block states. Check the workspace revision before editing. Test simultaneous transitions separately. Sequential circuits, pulse circuits and analog timing are outside this check.

## Planning before placement

Use `nuc.hdl.plan_layout(spec)` to compare macro placements. Use `nuc.hdl.apply_layout(spec)` on an empty HDL board to solve again and install the winner with instance metadata and source revisions. Both read the exported ports of source workspaces. Pin each source to a named snapshot to reproduce a plan across edits.

```js
const spec = {
  macros: [
    { name: "logic", workspace: "alu", group: 0 },
    { name: "reg", workspace: "accumulator", group: 1 }
  ],
  buses: [{ name: "writeback", from: "logic.y", to: "reg.d", weight: 4 }],
  objective: "balanced", max_dims: [256, 128, 256], max_bus_delay_gt: 32
};
return nuc.hdl.plan_layout(spec);
```

The objectives are `speed`, `compact` and `balanced`. Size and delay limits filter candidates before scoring. Read `rejected` for collision, crosstalk or budget failures. Delay is the maximum recorded interconnect timing. Validate multi-segment paths and internal logic in simulation. Each macro accepts `snapshot`, `fixed_origin`, `mirror_x`, `mirror_z` and `y_offset`. Buses accept `mode` (`direct`, `wire_or`, `auto_cross`, `vertical_control`) and `slice` ([source offset, destination offset, width]).

## Bundles and tap points

`hdl.plan_bus` previews the same bounded search as `hdl.route_bus`. It checks the entire bundle against existing blocks and new crosstalk. Stable priority is worst delay, skew, repeater count, then length. Explicit `z_lane` or signed X stubs select the original fixed geometry. Check `paths`, `delays_gt`, `max_delay_gt` and `skew_gt`. An explicit skew limit allows tuning the existing endpoint repeaters. Each delay-1 repeater has six game ticks of headroom. Verify pulse width after tuning.

```js
// Four eight-bit groups with three extra blocks of space between groups.
const stack = x => ({origin:[x,146,18], width:32, pitch:2, group_bits:8, group_pitch:19});
const bundle = {prefix:"word", from:stack(106), to:stack(86),
  max_skew_gt:0, supports:["cyan_concrete"]};
return nuc.hdl.plan_bus(bundle);
```

Either endpoint can instead be an explicit pin array. Stack heights follow `origin.y + floor(bit/group_bits)*group_pitch + (bit%group_bits)*pitch`. Use the measured spacing of the tiles. Use one concrete color for all new flat cells or one per bit with supports. Omit supports for automatic solid floors. A concrete color leaves required insulating supports in place. Use glass only for a one-way connection, a tower, electrical isolation or headroom above a wire climbing diagonally underneath. Explicit glass, stained glass and top_slab remain available. The older slab_separators flag only changes flat dust-to-dust separators. Keep solid downward stairs. Wire arms are resolved separately at commit. Source cells must be supplied separately. The destination is a repeater, which may replace an input lever.

Use `nuc.hdl.vertical_bus({prefix:"decode", lanes:[[0,0,0,6],[0,5,0,34],[0,10,34,0]], entry_from:"west", exit_to:"east"})` to build matched towers. Each lane specifies [shaft X, shaft Z, source Y, destination Y]. Wire to the returned entry and exit dust coordinates. The result covers the tower alone. Include both horizontal legs in your final timing check.

Reserve taps inside a path with `nuc.hdl.route_path({label:"clk",points:[[0,1,0],[26,1,0]],first:false,last:false,taps:[[15,1,0],[16,1,0]],source_strength:15})`. Specify the minimum active source dust strength. The router moves a refresh upstream when a junction or bend would otherwise starve. A reserved tap remains dust and still needs its branch wired.


## Register timing

Pass clock (one low lever), data (off lever array), storage (side-locked repeater array), q (output probes) and optionally receivers (digital probes immediately before storage) in LSB order. Run on a cleared and locked board.

~~~js
return nuc.hdl.measure_register({
  clock, data, storage, q, receivers,
  period_gt:32, high_gt:12, hold_gt:20, max_skew_gt:0
});
~~~

The private simulation toggles all bits high then low on two consecutive captures. With these settings the data changes 20 game ticks after each rising edge and 12 before the next. Each cycle reports per-bit unlock, Q transition and relock times relative to the clock. Receiver margins are the stable time before opening and after closing, in game ticks. Both must be positive. A null observation means the expected edge pair was missing or invalid. Inspect failures before relying on skew. Probe the assembled path again after routing the clock and data inputs. This measures the supplied stimuli at whole game ticks.

## Parameterized memory

The number of addresses is `2 ** address_bits`. The data width is independent. Compare candidates using exact block counts and pin positions before routing into a board. Planning previews the standalone tile at the requested origin. Placement checks the actual workspace for conflicts.

~~~js
const spec = {name:"microcode",kind:"rom",address_bits:5,width:32,
  words:["80000001","0000ffff","ff00ff00","ffffffff"]};
const plan = nuc.hdl.plan_memory(spec);
const placed = nuc.hdl.place_memory(spec);
return {bounds:plan.bounds,blocks:plan.blocks,q:placed.outputs.q};
~~~

All three kinds support 4–8 address bits. ROM and RAM support 1–64 data bits, defaulting to eight. Word and address pins are least significant first.

| Kind | Inputs | Outputs | Layout |
| --- | --- | --- | --- |
| decoder | address | reject | Mirrored, one active-low output per address. Omit width. |
| rom | address | q | One mirrored decoder for the entire word. Set bits have isolated taps on a shared return bus. |
| ram | read_addr0, write_addr, enable, clk, data | q0 | Straight rows with separate read and write decoders, rising-edge capture and one storage repeater per bit. |

In RAM, pair rows eight blocks apart. Mirror alternate rows across the return bus and share each interior input bus between its two neighboring rows. The 16-block refresh interval covers two rows. Feed the address planes from opposite edges. Use the support of each straight rail for its literal, then carry mismatch directly up a glass ladder to the lock or read gate. Reserve separate elevations for the two refresh paths. Stop each ladder at its highest receiver. Generate a second write branch only if a second storage copy exists. Inspect the lock window of each six-bit group because the refresh repeaters add delay. Hold address, enable and data steady until the highest group has relocked.

Provide ROM words in address order. Integers are unsigned. Strings are hexadecimal, with an optional 0x prefix. Use strings beyond the JavaScript safe integer range. Unspecified addresses read zero. Widening a ROM adds two levels per bit while preserving the address plane. Size each word riser for the highest set bit. Refresh long rises every six additional data levels. In Rust, `BoardRouter::mirrored_arms` reserves even tap positions for both `ArmFlow::Distribute` and `ArmFlow::Collect`.

Run `examples/memory.js` in an empty HDL workspace to create a working memory with a live panel. The panel handles up to 32 bits. For wider memories probe the `bits` array from `sim.read_bus`. Verify the top bit alone, all ones, zero and complementary patterns. For RAM also revisit the previous word after writing its neighbor. Measure the assembled timing again when width or depth changes.

## Rectangular memory and shared address rails

Start with a fixed-height rectangular footprint. Run the address bits in a central stack at two-block vertical pitch. Split each row into two mirrored arms. Dust powers the opaque support beneath it. Both faces of that support can feed a comparison without adding a dust stub. This lets two banks share a single arm. Put the taps at even offsets and the refresh repeaters in unused odd positions. After a repeater the fifteenth dust still has strength one. Put the next repeater at position 16 if the run continues. Check the actual source strength when joining an existing route.

Each word has one comparison per address bit. For an expected zero a repeater passes a high mismatch. For an expected one a wall torch emits a mismatch on a low input. Collect these signals in a rising dust ladder. A low output means every bit matched. Give long vertical paths their own strength budget. In the eight-bit plane the bottom mismatch needs a refreshed path. Use glass under the ladder for the diagonal climbs and under a repeater directly above a torch to avoid powering the next rail. Flat buses and ordinary taps use solid supports.

Run `cargo run -p nucleation-mcp --example mirrored > mirrored.js` and paste the installer into JS Exec in an empty HDL workspace. In Rust, `nucleation_hdl::hardware::straight::mirrored_decoder(bits)` returns a tile for 4–8 bits. The input is `address` in little-endian order. The output `reject[n]` is active low, including word zero. For eight bits the low nibble selects a tap, bit 4 the arm, bit 5 the face and the top two bits the row.

Apply 0 then 255 in the panel. In mc-tick the decoder selected multiple words for four game ticks. The reverse transition selected no word for eight ticks. Hold the write strobe inactive until the decoder and data have settled. Mirror symmetry alone does not equalize travel time between near and far taps. Check both directions and probe the lock pins after connecting storage.

The separate `examples/hdl/rwm001.js` panel targets the original 69 × 38 × 71 RWM001 schematic at its native coordinates. Import it as a schematic workspace so comparator reference inventories survive. Its storage columns alternate between two heights. Use the measured physical address map for probes because several high addresses are out of sequence. Test FF then 00 on the same address to detect a weak write control rail that prevents clearing. Compare the stored bits with the output lamps.

## Dense register bank and decoder

Generate a Studio JS Exec installer from the repository root. Run each installer in its own empty HDL workspace.

~~~sh
cargo run -p nucleation-mcp --example staggered > bank.js
cargo run -p nucleation-mcp --example staggered -- decoder > decoder.js
~~~

The physical builders live in `nucleation_hdl::hardware::staggered`. Use `staggered_bank(width)` for six 1–8 bit words with parallel outputs. The three address pins and the write strobe drive a common mismatch plane. The tile exposes six independent words and leaves addresses 0 and 7 unwritable. A shared rising data bus visits the same bit in successive words. The gap between two bits in one word carries a component from the next word. Keep the opaque caps over the final lock taps to prevent vertical coupling into the high data bit.

This bank is level sensitive. Hold write low, set address and data, wait 12 game ticks, pulse write for 12 ticks, then hold both buses for 12 more ticks. At these lever contacts the storage repeaters unlock on tick 10, the changed bits switch on tick 12, and the locks close on tick 22. Take new timing measurements after changing the leads. Use a pipeline register when you need an edge-triggered interface.

The standalone `spiral_decoder()` has five address rails at two-block pitch. A 2×2 solid spiral collects the mismatches for each address. A repeater passes a high input when the expected bit is zero. A wall torch passes a low input as a mismatch when the expected bit is one. The first output of `reject` corresponds to address 1. A low line selects the word. All high means no word is selected.

The five rails refresh together between groups. Across all 1,024 ordered transitions in mc-tick the last change occurred by tick 12. Changing from 31 to 6 briefly selects both words. Allow the whole decoder to settle before write enable. Recheck all ordered pairs after changing rail lengths or timing. The generated example samples the actual reject lines every tick.
