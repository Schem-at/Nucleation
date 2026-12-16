# Nucleation HDL Tile & Router Reference

## Procedural Tiles (`hdl.*`)
- `hdl.place_alu`: `{ name, width, origin, mirror_x?, mirror_z? }` -> inputs `a`, `b`, `sub`, `logic`, `copy`; outputs `y`
- `hdl.place_pipe_reg`: `{ name, width, origin, stall?, flush?, mirror_x?, mirror_z? }` -> inputs `d`, `clk`, (`stall`, `flush`); outputs `q`
- `hdl.place_word_mux`: `{ name, width, origin, mirror_x?, mirror_z? }` -> inputs `a`, `b`, `sel`; outputs `y`
- `hdl.place_bitwise`: `{ name, width, origin, mirror_x?, mirror_z? }` -> inputs `a`, `b`, `and_en`, `or_en`; outputs `y`
- `hdl.place_shifter`: `{ name, width, origin, mirror_x?, mirror_z? }` -> inputs `a`, `shamt`, `enable`, `right`, `arith`; outputs `y`
- `hdl.place_register_strip`: `{ name, width, origin, center_clock?, mirror_x?, mirror_z? }` -> inputs `data`, `clk`; outputs `q`
- `hdl.place_memory`: `{ name, kind: "regfile"|"ram", word_width, depth, east_data?, origin, mirror_x?, mirror_z? }`
- `hdl.place_fwd_mux`: `{ name, width?, origin, mirror_x?, mirror_z? }`
- `hdl.place_reg_eq5`: `{ name, origin, mirror_x?, mirror_z? }`
- `hdl.place_inline_imm`: `{ name, origin, mirror_x?, mirror_z? }`
- `hdl.place_mul32`: `{ name, origin, mirror_x?, mirror_z? }`
- `hdl.place_cache_phys`: `{ name, lines?, address_width?, word_width?, origin, mirror_x?, mirror_z? }`
- `hdl.place_oscillator`: `{ name, period, mount_to_input?, origin? }` (mounts onto an existing `clk` input pin or places standalone)
- `hdl.place_barrel_display64`: `{ name, origin }`
- `hdl.compile_blif`: `{ name, blif, origin, mirror_x?, mirror_z? }`

## Routing (`hdl.*`)
- `hdl.route_path`: `{ label, points: [[x,y,z], ...], first?: true, last?: true, span?: 14, last_dust?: false }`
- `hdl.route_bus`: `{ prefix, from: [[x,y,z], ...], to: [[x,y,z], ...], waypoints_fn_mode?: "direct"|"z_corridor"|"x_corridor", lane?: i32, span?: 14 }`
- `hdl.or_into`: `{ label, points: [[x,y,z], ...], target: [x,y,z] }`
- `hdl.glow_riser_up`: `{ label, x, z, y_lo, y_hi, entry_from, exit_to }`
- `hdl.glass_tower_up`: `{ label, x, z, y_lo, y_hi, entry_from, exit_to }`
- `hdl.spiral_drop_down`: `{ label, x, z, y_hi, y_lo, entry_from, exit_to }`
- `hdl.equalize_delay`: `{ start: [x,y,z], dx, dz, extra_gt }`
- `hdl.drc`: `{ whitelist_pairs?: [[a, b], ...] }`
- `hdl.timing`: `{ top_n?: 10 }`
