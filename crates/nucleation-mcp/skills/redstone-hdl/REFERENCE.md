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
- `hdl.route_path`: `{ label, points: [[x,y,z], ...], first?: true, last?: true, span?: 14, last_dust?: false }`
- `hdl.route_bus`: `{ prefix, from: [[x,y,z], ...], to: [[x,y,z], ...], z_lane?: number, x_stub_out?: 2, x_stub_in?: -2, span?: 14 }`
- `hdl.or_into`: `{ label, points: [[x,y,z], ...], target: [x,y,z] }`
- `hdl.glow_riser_up`: `{ label, x, z, y_lo, y_hi, entry_from, exit_to }`
- `hdl.glass_tower_up`: `{ label, x, z, y_lo, y_hi, entry_from, exit_to }`
- `hdl.spiral_drop_down`: `{ label, x, z, y_hi, y_lo, entry_from, exit_to }`
- `hdl.equalize_delay`: `{ start: [x,y,z], dx, dz, extra_gt }`
- `hdl.put_block`: `{ pos: [x,y,z], state, replace?: false, with_glass_floor?: false, label? }`
- `hdl.add_input`: `{ name, pos: [x,y,z] }`
- `hdl.drc`: `{ limit?: 50, include_internal?: false }`
- `hdl.timing`: `{ top_n?: 10 }`
