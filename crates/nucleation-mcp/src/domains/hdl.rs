//! `hdl.*` domain — procedural redstone hardware tiles, deterministic 3D `BoardRouter`,
//! 2×1 `glow_riser_up` / `glass_tower_up` / `spiral_drop_down`, crosstalk DRC, and `TimingBudget`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use nucleation_hdl::{
    hardware::Point,
    pla::DUST,
    routing::{check_crosstalk, mirror, BoardRouter, DEFAULT_SPAN},
    Alu, BarrelShifter, Bitwise, CachePhys, CarryCancelAdder, FwdMux, InlineImmGen32, Memory,
    MmioBarrelDisplay64, Mul32, Oscillator, PipelineReg, RegEq5, RegisterStrip, Tile, WordMux,
};
use serde_json::{json, Value};

use crate::domains::{parse_dir, parse_p3, parse_p3_list};
use crate::registry::{OpRegistry, OpSpec};
use crate::session::{
    now_unix_ms, HdlBoardState, InstanceMeta, WorkspaceDependency, WorkspaceKind,
};

/// Run HDL crosstalk DRC formatted for the HTTP workbench endpoint `GET /api/workspaces/{id}/drc`.
/// For non-HDL workspaces, returns a clean report with empty issues and empty pins.
#[cfg(feature = "http")]
pub(crate) fn drc_report_for_http(
    ws: &crate::session::Workspace,
    limit: usize,
    include_internal: bool,
) -> Value {
    let pins_full = ws.pins_json();
    let pins = json!({
        "inputs": pins_full.get("inputs").cloned().unwrap_or_else(|| json!({})),
        "outputs": pins_full.get("outputs").cloned().unwrap_or_else(|| json!({}))
    });
    let Some(hdl) = &ws.hdl else {
        return json!({
            "workspace": ws.id,
            "clean": true,
            "issueCount": 0,
            "issues": [],
            "pins": pins
        });
    };

    let raw_issues = check_crosstalk(&hdl.router.tile);
    let mut pairs: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut formatted = Vec::new();
    for iss in &raw_issues {
        let kind = format!("{:?}", iss.kind);
        if !include_internal
            && (kind == "UnlabeledDust" || (iss.net.is_none() && iss.other_net.is_none()))
        {
            continue;
        }
        let na = iss.net.as_deref().unwrap_or("<tile>").to_string();
        let nb = iss.other_net.as_deref().unwrap_or("<tile>").to_string();
        let (a, b) = if na <= nb {
            (na.clone(), nb.clone())
        } else {
            (nb.clone(), na.clone())
        };
        if pairs.insert((kind.clone(), a, b)) && formatted.len() < limit {
            let detail = if iss.message.is_empty() {
                format!("{kind} between {na} and {nb}")
            } else {
                iss.message.clone()
            };
            formatted.push(json!({
                "pos": [iss.pos.0, iss.pos.1, iss.pos.2],
                "kind": kind,
                "detail": detail,
                "netA": na,
                "netB": nb,
                "otherPos": iss.other.map(|p| [p.0, p.1, p.2])
            }));
        }
    }

    json!({
        "workspace": ws.id,
        "clean": pairs.is_empty(),
        "issueCount": pairs.len(),
        "issues": formatted,
        "pins": pins
    })
}

fn ensure_hdl<'a>(
    ws: &'a mut crate::session::Workspace,
) -> Result<&'a mut HdlBoardState, String> {
    if ws.kind != WorkspaceKind::Hdl {
        return Err(format!(
            "workspace {:?} has kind {:?}; create an 'hdl' workspace for hdl.* ops",
            ws.id, ws.kind
        ));
    }
    Ok(ws.hdl.get_or_insert_with(HdlBoardState::default))
}

fn place_tile_and_record(
    hdl: &mut HdlBoardState,
    name: &str,
    kind: &str,
    mut tile: Tile,
    origin: Point,
    mirror_x: bool,
    mirror_z: bool,
) -> Result<Value, String> {
    if hdl.instances.contains_key(name) {
        return Err(format!("instance {name:?} already placed on this board"));
    }
    if mirror_x || mirror_z {
        tile = mirror(
            tile,
            if mirror_x { -1 } else { 1 },
            if mirror_z { -1 } else { 1 },
        );
    }
    let (lo, hi) = if tile.build.cells.is_empty() {
        (origin, origin)
    } else {
        let (a, b) = tile.build.bounds();
        (
            (a.0 + origin.0, a.1 + origin.1, a.2 + origin.2),
            (b.0 + origin.0, b.1 + origin.1, b.2 + origin.2),
        )
    };
    let mut inputs = BTreeMap::new();
    for (k, pts) in &tile.inputs {
        inputs.insert(
            k.clone(),
            pts.iter()
                .map(|&(x, y, z)| [x + origin.0, y + origin.1, z + origin.2])
                .collect(),
        );
    }
    let mut outputs = BTreeMap::new();
    for (k, pts) in &tile.outputs {
        outputs.insert(
            k.clone(),
            pts.iter()
                .map(|&(x, y, z)| [x + origin.0, y + origin.1, z + origin.2])
                .collect(),
        );
    }
    let cell_count = tile.build.cells.len();
    let occupied_cells: Vec<[i32; 3]> = tile
        .build
        .cells
        .keys()
        .map(|&(x, y, z)| [x + origin.0, y + origin.1, z + origin.2])
        .collect();
    hdl.router
        .place(name, &tile, origin)
        .map_err(|e| format!("place {name} ({kind}) at {origin:?}: {e}"))?;

    let meta = InstanceMeta {
        name: name.to_string(),
        kind: kind.to_string(),
        origin: [origin.0, origin.1, origin.2],
        mirror_x,
        mirror_z,
        bounds: ([lo.0, lo.1, lo.2], [hi.0, hi.1, hi.2]),
        inputs: inputs.clone(),
        outputs: outputs.clone(),
        occupied_cells,
    };
    hdl.instances.insert(name.to_string(), meta);

    Ok(json!({
        "instance": name,
        "kind": kind,
        "origin": [origin.0, origin.1, origin.2],
        "blocks": cell_count,
        "bounds": { "min": [lo.0, lo.1, lo.2], "max": [hi.0, hi.1, hi.2] },
        "inputs": inputs,
        "outputs": outputs
    }))
}

fn parse_placement_common(args: &Value) -> Result<(String, Point, bool, bool), String> {
    let name = args
        .get("name")
        .and_then(Value::as_str)
        .ok_or("missing string `name`")?
        .to_string();
    let origin = args
        .get("origin")
        .map(|v| parse_p3(v, "origin"))
        .transpose()?
        .unwrap_or((0, 0, 0));
    let mx = args.get("mirror_x").and_then(Value::as_bool).unwrap_or(false);
    let mz = args.get("mirror_z").and_then(Value::as_bool).unwrap_or(false);
    Ok((name, origin, mx, mz))
}

fn register_tile_op(
    reg: &mut OpRegistry,
    name: &'static str,
    summary: &'static str,
    tags: &'static [&'static str],
    args_schema: Value,
    ts_sig: &'static str,
    builder: impl Fn(&Value) -> Result<(String, Tile), String> + Send + Sync + 'static,
) {
    let builder = Arc::new(builder);
    reg.register(OpSpec {
        name,
        domain: "hdl",
        summary,
        tags,
        mutates: true,
        long_running: false,
        args_schema,
        ts_sig,
        handler: Arc::new(move |sessions, ws_id, args| {
            let (inst, origin, mx, mz) = parse_placement_common(args)?;
            let (kind, tile) = builder(args)?;
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                place_tile_and_record(hdl, &inst, &kind, tile, origin, mx, mz)
            })
        }),
    });
}

fn common_tile_schema(extra_props: Value) -> Value {
    let mut props = serde_json::Map::new();
    props.insert("name".into(), json!({ "type": "string" }));
    props.insert(
        "origin".into(),
        json!({ "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }),
    );
    props.insert("mirror_x".into(), json!({ "type": "boolean" }));
    props.insert("mirror_z".into(), json!({ "type": "boolean" }));
    if let Some(map) = extra_props.as_object() {
        for (k, v) in map {
            props.insert(k.clone(), v.clone());
        }
    }
    json!({
        "type": "object",
        "required": ["name"],
        "properties": Value::Object(props)
    })
}

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "hdl",
        "Procedural 3D redstone hardware tiles, BoardRouter deterministic wiring, vertical risers/drops, crosstalk DRC, and TimingBudget.",
    );

    // ---- 1. Procedural Hardware Tiles ----

    register_tile_op(
        reg,
        "hdl.place_alu",
        "Place an N-bit ripple-carry ALU (ADD/SUB/XOR/COPY) with 2Y-pitch stacked buses.",
        &["alu", "adder", "subtractor", "datapath", "tile"],
        common_tile_schema(json!({ "width": { "type": "integer", "minimum": 1, "maximum": 64, "default": 8 } })),
        "(args: { name: string; width?: number; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let tile = Alu::new()
                .word_width(w)
                .build()
                .and_then(|h| h.tile())
                .map_err(|e| e.to_string())?;
            Ok((format!("Alu({w})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_cca",
        "Place an N-bit solid-state Carry-Cancel Adder (`alu_mode=false`: a+b+cin -> y,cout; `alu_mode=true`: drop-in CCA ALU with sub/logic/copy, 1.5x-2.2x faster than ripple-carry).",
        &["cca", "adder", "alu", "carry-cancel", "fast", "datapath", "tile"],
        common_tile_schema(json!({
            "width": { "type": "integer", "minimum": 1, "maximum": 64, "default": 16 },
            "alu_mode": { "type": "boolean", "default": false }
        })),
        "(args: { name: string; width?: number; alu_mode?: boolean; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(16) as usize;
            let alu_mode = args.get("alu_mode").and_then(Value::as_bool).unwrap_or(false);
            let cca = if alu_mode {
                CarryCancelAdder::alu(w)
            } else {
                CarryCancelAdder::new(w)
            };
            let tile = cca.build().and_then(|h| h.tile()).map_err(|e| e.to_string())?;
            let label = if alu_mode {
                format!("CcaAlu({w})")
            } else {
                format!("CarryCancelAdder({w})")
            };
            Ok((label, tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_pipe_reg",
        "Place an inline vertical N-bit rising-edge PipelineReg (repeater-lock DFF with optional stall/flush).",
        &["register", "pipeline", "dff", "latch", "dataloop", "tile"],
        common_tile_schema(json!({
            "width": { "type": "integer", "minimum": 1, "maximum": 64, "default": 8 },
            "stall": { "type": "boolean", "default": false },
            "flush": { "type": "boolean", "default": false }
        })),
        "(args: { name: string; width?: number; stall?: boolean; flush?: boolean; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let mut pr = PipelineReg::new(w);
            if args.get("stall").and_then(Value::as_bool).unwrap_or(false) {
                pr = pr.with_stall();
            }
            if args.get("flush").and_then(Value::as_bool).unwrap_or(false) {
                pr = pr.with_flush();
            }
            let tile = pr.build().and_then(|h| h.tile()).map_err(|e| e.to_string())?;
            Ok((format!("PipelineReg({w})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_word_mux",
        "Place an N-bit 2:1 WordMux (`y = sel ? b : a`).",
        &["mux", "selector", "datapath", "tile"],
        common_tile_schema(json!({ "width": { "type": "integer", "minimum": 1, "maximum": 64, "default": 8 } })),
        "(args: { name: string; width?: number; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let tile = WordMux::new(w)
                .build()
                .and_then(|h| h.tile())
                .map_err(|e| e.to_string())?;
            Ok((format!("WordMux({w})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_bitwise",
        "Place an N-bit Bitwise AND/OR unit.",
        &["bitwise", "and", "or", "logic", "tile"],
        common_tile_schema(json!({ "width": { "type": "integer", "minimum": 1, "maximum": 64, "default": 8 } })),
        "(args: { name: string; width?: number; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let tile = Bitwise::new(w)
                .build()
                .and_then(|h| h.tile())
                .map_err(|e| e.to_string())?;
            Ok((format!("Bitwise({w})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_shifter",
        "Place an N-bit BarrelShifter (SLL/SRL/SRA).",
        &["shifter", "barrel", "shift", "tile"],
        common_tile_schema(json!({ "width": { "type": "integer", "minimum": 2, "maximum": 64, "default": 8 } })),
        "(args: { name: string; width?: number; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let tile = BarrelShifter::new(w)
                .build()
                .and_then(|h| h.tile())
                .map_err(|e| e.to_string())?;
            Ok((format!("BarrelShifter({w})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_register_strip",
        "Place a horizontal N-bit rising-edge RegisterStrip (ideal for pipeline control/PC registers).",
        &["register", "strip", "control", "pc", "tile"],
        common_tile_schema(json!({
            "width": { "type": "integer", "minimum": 1, "maximum": 128, "default": 8 },
            "center_clock": { "type": "boolean", "default": true }
        })),
        "(args: { name: string; width?: number; center_clock?: boolean; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let cc = args.get("center_clock").and_then(Value::as_bool).unwrap_or(true);
            let tile = RegisterStrip::new(w)
                .center_clock(cc)
                .build()
                .and_then(|h| h.tile())
                .map_err(|e| e.to_string())?;
            Ok((format!("RegisterStrip({w})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_memory",
        "Place a multi-port register file (`kind='regfile'`) or RAM (`kind='ram'`).",
        &["memory", "regfile", "ram", "storage", "tile"],
        common_tile_schema(json!({
            "kind": { "type": "string", "enum": ["regfile", "ram"], "default": "regfile" },
            "word_width": { "type": "integer", "minimum": 1, "maximum": 64, "default": 8 },
            "depth": { "type": "integer", "minimum": 2, "maximum": 64, "default": 4 },
            "east_data": { "type": "boolean", "default": true }
        })),
        "(args: { name: string; kind?: 'regfile'|'ram'; word_width?: number; depth?: number; east_data?: boolean; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let kind = args.get("kind").and_then(Value::as_str).unwrap_or("regfile");
            let ww = args.get("word_width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(4) as usize;
            let east = args.get("east_data").and_then(Value::as_bool).unwrap_or(true);
            let mut m = if kind == "ram" {
                Memory::ram()
            } else {
                Memory::register_file()
            }
            .word_width(ww)
            .depth(depth);
            if east {
                m = m.east_data();
            }
            let tile = m.build().and_then(|h| h.tile()).map_err(|e| e.to_string())?;
            Ok((format!("Memory({kind},{depth}x{ww})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_fwd_mux",
        "Place an N-bit 3:1 inline pipeline forwarding mux (`FwdMux`).",
        &["forwarding", "mux", "pipeline", "tile"],
        common_tile_schema(json!({ "width": { "type": "integer", "minimum": 1, "maximum": 64, "default": 8 } })),
        "(args: { name: string; width?: number; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let w = args.get("width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let tile = FwdMux::new(w)
                .build()
                .and_then(|h| h.tile())
                .map_err(|e| e.to_string())?;
            Ok((format!("FwdMux({w})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_reg_eq5",
        "Place a 5-bit register hazard comparator (`RegEq5`: `hit = we & (rd != 0) & (rs == rd)`).",
        &["hazard", "forwarding", "comparator", "tile"],
        common_tile_schema(json!({})),
        "(args: { name: string; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |_args| {
            let tile = RegEq5::new()
                .build()
                .and_then(|h| h.tile())
                .map_err(|e| e.to_string())?;
            Ok(("RegEq5".into(), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_inline_imm",
        "Place the 32-bit inline RV32I immediate generator (`InlineImmGen32`).",
        &["immediate", "riscv", "decode", "tile"],
        common_tile_schema(json!({})),
        "(args: { name: string; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |_args| {
            let tile = InlineImmGen32::new().tile().map_err(|e| e.to_string())?;
            Ok(("InlineImmGen32".into(), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_mul32",
        "Place the single-cycle 32-bit Radix-4 Booth + 4:2 CSA hardware multiplier (`Mul32`).",
        &["multiplier", "mul32", "rv32m", "tile"],
        common_tile_schema(json!({})),
        "(args: { name: string; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |_args| {
            let tile = Mul32::new()
                .build()
                .and_then(|h| h.tile())
                .map_err(|e| e.to_string())?;
            Ok(("Mul32".into(), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_cache_phys",
        "Place a coherent direct-mapped physical L1 write-through data cache (`CachePhys`).",
        &["cache", "memory", "l1", "tile"],
        common_tile_schema(json!({
            "lines": { "type": "integer", "default": 4 },
            "address_width": { "type": "integer", "default": 4 },
            "word_width": { "type": "integer", "default": 8 }
        })),
        "(args: { name: string; lines?: number; address_width?: number; word_width?: number; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |args| {
            let lines = args.get("lines").and_then(Value::as_u64).unwrap_or(4) as usize;
            let aw = args.get("address_width").and_then(Value::as_u64).unwrap_or(4) as usize;
            let ww = args.get("word_width").and_then(Value::as_u64).unwrap_or(8) as usize;
            let tile = CachePhys::new()
                .lines(lines)
                .address_width(aw)
                .word_width(ww)
                .tile()
                .map_err(|e| e.to_string())?;
            Ok((format!("CachePhys({lines}x{ww})"), tile))
        },
    );

    register_tile_op(
        reg,
        "hdl.place_barrel_display64",
        "Place the ultra-thin 20-block-deep random-access 64×64 `MmioBarrelDisplay64`.",
        &["display", "mmio", "screen", "barrel", "tile"],
        common_tile_schema(json!({})),
        "(args: { name: string; origin?: P3; mirror_x?: boolean; mirror_z?: boolean }): PlacedTile",
        |_args| {
            let tile = MmioBarrelDisplay64::new().tile().map_err(|e| e.to_string())?;
            Ok(("MmioBarrelDisplay64".into(), tile))
        },
    );

    reg.register(OpSpec {
        name: "hdl.place_oscillator",
        domain: "hdl",
        summary: "Place an on-board clock Oscillator (standalone at `origin`, or mounted directly onto an existing board input pin via `mount_to_input`).",
        tags: &["clock", "oscillator", "period", "tile"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name", "period"],
            "properties": {
                "name": { "type": "string" },
                "period": { "type": "integer", "minimum": 8, "description": "Clock period in game ticks (multiple of 4)" },
                "mount_to_input": { "type": "string", "description": "Optional existing board input name (e.g. 'clk') to mount directly onto" },
                "origin": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }
            }
        }),
        ts_sig: "(args: { name: string; period: number; mount_to_input?: string; origin?: P3 }): PlacedTile",
        handler: Arc::new(|sessions, ws_id, args| {
            let name = args
                .get("name")
                .and_then(Value::as_str)
                .ok_or("missing string `name`")?;
            let period = args
                .get("period")
                .and_then(Value::as_u64)
                .ok_or("missing integer `period`")?;
            let mount_to = args.get("mount_to_input").and_then(Value::as_str);
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                if let Some(input_key) = mount_to {
                    let pt = Oscillator::new(period)
                        .mount(&mut hdl.router.tile, input_key, name)
                        .map_err(|e| format!("mount oscillator {name}: {e}"))?;
                    let enable_key = format!("{name}.enable");
                    let clk_key = format!("{name}.clk");
                    let enable = hdl
                        .router
                        .tile
                        .inputs
                        .get(&enable_key)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(x, y, z)| [x, y, z])
                        .collect::<Vec<_>>();
                    let clk = hdl
                        .router
                        .tile
                        .outputs
                        .get(&clk_key)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(x, y, z)| [x, y, z])
                        .collect::<Vec<_>>();
                    Ok(json!({
                        "instance": name,
                        "kind": format!("Oscillator({period})"),
                        "mountedTo": input_key,
                        "origin": [pt.0, pt.1, pt.2],
                        "inputs": { "enable": enable },
                        "outputs": { "clk": clk }
                    }))
                } else {
                    let origin = args
                        .get("origin")
                        .map(|v| parse_p3(v, "origin"))
                        .transpose()?
                        .unwrap_or((0, 0, 0));
                    let tile = Oscillator::new(period)
                        .tile()
                        .map_err(|e| e.to_string())?;
                    place_tile_and_record(
                        hdl,
                        name,
                        &format!("Oscillator({period})"),
                        tile,
                        origin,
                        false,
                        false,
                    )
                }
            })
        }),
    });

    // ---- 2. Deterministic BoardRouter Primitives ----

    reg.register(OpSpec {
        name: "hdl.route_path",
        domain: "hdl",
        summary: "Route a labeled 3D orthogonal/staircase redstone wire with strength-exact repeater insertion (`BoardRouter::path`).",
        tags: &["route", "wire", "path", "repeater", "board_router"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["label", "points"],
            "properties": {
                "label": { "type": "string" },
                "points": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "first": { "type": "boolean", "default": true },
                "last": { "type": "boolean", "default": true },
                "span": { "type": "integer", "minimum": 1, "maximum": 14, "default": 14 },
                "last_dust": { "type": "boolean", "default": false, "description": "Set true for PipelineReg.clk pins so the final pin cell is DUST driven by a repeater 1 block prior" }
            }
        }),
        ts_sig: "(args: { label: string; points: P3[]; first?: boolean; last?: boolean; span?: number; last_dust?: boolean }): NetTiming",
        handler: Arc::new(|sessions, ws_id, args| {
            let label = args
                .get("label")
                .and_then(Value::as_str)
                .ok_or("missing string `label`")?;
            let mut pts = parse_p3_list(args.get("points").ok_or("missing `points`")?, "points")?;
            if pts.len() < 2 {
                return Err("points must have at least 2 coordinates".into());
            }
            let first = args.get("first").and_then(Value::as_bool).unwrap_or(true);
            let last = args.get("last").and_then(Value::as_bool).unwrap_or(true);
            let span = args
                .get("span")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_SPAN as u64) as usize;
            let last_dust = args.get("last_dust").and_then(Value::as_bool).unwrap_or(false);

            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let final_pin = *pts.last().unwrap();
                if last_dust {
                    // Stop 1 block before `final_pin` with a repeater pointing into `final_pin`, then replace `final_pin` with DUST.
                    let prev = pts[pts.len() - 2];
                    let dx = (final_pin.0 - prev.0).signum();
                    let dy = (final_pin.1 - prev.1).signum();
                    let dz = (final_pin.2 - prev.2).signum();
                    if dy != 0 || (dx.abs() + dz.abs()) != 1 {
                        return Err("last_dust requires a flat cardinal final segment into the pin".into());
                    }
                    let pre_pin = (final_pin.0 - dx, final_pin.1, final_pin.2 - dz);
                    *pts.last_mut().unwrap() = pre_pin;
                    pts.dedup();
                    let nt = hdl
                        .router
                        .path_with_span(label, &pts, first, true, span)
                        .map_err(|e| format!("route_path {label}: {e}"))?;
                    hdl.router
                        .replace(final_pin, DUST)
                        .map_err(|e| format!("replace final pin {final_pin:?}: {e}"))?;
                    return Ok(json!({
                        "label": label,
                        "repeaters": nt.repeaters,
                        "delay_gt": nt.delay_gt,
                        "length": nt.length
                    }));
                }
                let nt = hdl
                    .router
                    .path_with_span(label, &pts, first, last, span)
                    .map_err(|e| format!("route_path {label}: {e}"))?;
                Ok(json!({
                    "label": label,
                    "repeaters": nt.repeaters,
                    "delay_gt": nt.delay_gt,
                    "length": nt.length
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.route_bus",
        domain: "hdl",
        summary: "Route a stacked multi-bit 2Y-pitch bus (`from[i] -> to[i]`) cleanly with optional intermediate `z_lane` or `x_out`/`x_in` offsets.",
        tags: &["bus", "route", "multi-bit", "stacked", "board_router"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["prefix", "from", "to"],
            "properties": {
                "prefix": { "type": "string" },
                "from": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "to": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "z_lane": { "type": "integer", "description": "Optional Z corridor to detour along (ideal for wraparound feedback buses)" },
                "x_stub_out": { "type": "integer", "default": 2, "description": "Signed X step out of each source pin before turning" },
                "x_stub_in": { "type": "integer", "default": -2, "description": "Signed X offset from each destination pin before final entry" },
                "span": { "type": "integer", "default": 14 }
            }
        }),
        ts_sig: "(args: { prefix: string; from: P3[]; to: P3[]; z_lane?: number; x_stub_out?: number; x_stub_in?: number; span?: number }): { bits: number; max_delay_gt: number; total_repeaters: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let prefix = args
                .get("prefix")
                .and_then(Value::as_str)
                .ok_or("missing string `prefix`")?;
            let from = parse_p3_list(args.get("from").ok_or("missing `from`")?, "from")?;
            let to = parse_p3_list(args.get("to").ok_or("missing `to`")?, "to")?;
            if from.len() != to.len() || from.is_empty() {
                return Err(format!(
                    "from ({}) and to ({}) must have equal non-zero bit width",
                    from.len(),
                    to.len()
                ));
            }
            let z_lane = args.get("z_lane").and_then(Value::as_i64).map(|v| v as i32);
            let x_stub_out = args.get("x_stub_out").and_then(Value::as_i64).unwrap_or(2) as i32;
            let x_stub_in = args.get("x_stub_in").and_then(Value::as_i64).unwrap_or(-2) as i32;
            let span = args
                .get("span")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_SPAN as u64) as usize;

            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let mut max_delay = 0u32;
                let mut total_reps = 0usize;
                for (i, (&src, &dst)) in from.iter().zip(&to).enumerate() {
                    if src.1 != dst.1 {
                        return Err(format!(
                            "hdl.route_bus bit {i}: src Y ({}) != dst Y ({}); use hdl.route_path or vertical risers for level changes",
                            src.1, dst.1
                        ));
                    }
                    let y = src.1;
                    let mut pts = vec![src];
                    if let Some(zl) = z_lane {
                        pts.push((src.0 + x_stub_out, y, src.2));
                        pts.push((src.0 + x_stub_out, y, zl));
                        pts.push((dst.0 + x_stub_in, y, zl));
                        pts.push((dst.0 + x_stub_in, y, dst.2));
                    } else if src.2 != dst.2 {
                        let mid_x = src.0 + x_stub_out;
                        pts.push((mid_x, y, src.2));
                        pts.push((mid_x, y, dst.2));
                    }
                    pts.push(dst);
                    pts.dedup();
                    let nt = hdl
                        .router
                        .path_with_span(&format!("{prefix}_{i}"), &pts, true, true, span)
                        .map_err(|e| format!("route_bus {prefix}_{i}: {e}"))?;
                    max_delay = max_delay.max(nt.delay_gt);
                    total_reps += nt.repeaters;
                }
                Ok(json!({
                    "prefix": prefix,
                    "bits": from.len(),
                    "max_delay_gt": max_delay,
                    "total_repeaters": total_reps
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.or_into",
        domain: "hdl",
        summary: "Merge a routed wire cleanly into an existing dust target cell via an isolated diode repeater.",
        tags: &["or", "merge", "wire", "board_router"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["label", "points", "target"],
            "properties": {
                "label": { "type": "string" },
                "points": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "target": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }
            }
        }),
        ts_sig: "(args: { label: string; points: P3[]; target: P3 }): NetTiming",
        handler: Arc::new(|sessions, ws_id, args| {
            let label = args.get("label").and_then(Value::as_str).ok_or("missing `label`")?;
            let pts = parse_p3_list(args.get("points").ok_or("missing `points`")?, "points")?;
            let target = parse_p3(args.get("target").ok_or("missing `target`")?, "target")?;
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let nt = hdl
                    .router
                    .or_into(label, &pts, target)
                    .map_err(|e| format!("or_into {label}: {e}"))?;
                Ok(json!({
                    "label": label,
                    "repeaters": nt.repeaters,
                    "delay_gt": nt.delay_gt,
                    "length": nt.length
                }))
            })
        }),
    });

    for (op_name, kind_tag, desc) in [
        (
            "hdl.glow_riser_up",
            "glow",
            "Build a compact 2×1 alternating glowstone/glass upward riser (packs at pitch 2!).",
        ),
        (
            "hdl.glass_tower_up",
            "glass",
            "Build a 3×2 glass+dust spiral upward tower.",
        ),
        (
            "hdl.spiral_drop_down",
            "spiral",
            "Build a 3×3 downward spiral drop tower.",
        ),
    ] {
        reg.register(OpSpec {
            name: op_name,
            domain: "hdl",
            summary: desc,
            tags: &["vertical", "riser", "tower", "drop", "board_router"],
            mutates: true,
            long_running: false,
            args_schema: json!({
                "type": "object",
                "required": ["label", "x", "z", "y_lo", "y_hi", "entry_from", "exit_to"],
                "properties": {
                    "label": { "type": "string" },
                    "x": { "type": "integer" },
                    "z": { "type": "integer" },
                    "y_lo": { "type": "integer" },
                    "y_hi": { "type": "integer" },
                    "entry_from": { "type": "string", "enum": ["north", "south", "east", "west"] },
                    "exit_to": { "type": "string", "enum": ["north", "south", "east", "west"] }
                }
            }),
            ts_sig: "(args: { label: string; x: number; z: number; y_lo: number; y_hi: number; entry_from: Dir; exit_to: Dir }): { entry: P3; exit: P3; repeaters: number; delay_gt: number }",
            handler: Arc::new(move |sessions, ws_id, args| {
                let label = args.get("label").and_then(Value::as_str).ok_or("missing `label`")?;
                let x = args.get("x").and_then(Value::as_i64).ok_or("missing `x`")? as i32;
                let z = args.get("z").and_then(Value::as_i64).ok_or("missing `z`")? as i32;
                let y_lo = args.get("y_lo").and_then(Value::as_i64).ok_or("missing `y_lo`")? as i32;
                let y_hi = args.get("y_hi").and_then(Value::as_i64).ok_or("missing `y_hi`")? as i32;
                let ef = parse_dir(args.get("entry_from").and_then(Value::as_str).ok_or("missing `entry_from`")?)?;
                let et = parse_dir(args.get("exit_to").and_then(Value::as_str).ok_or("missing `exit_to`")?)?;
                sessions.with_ws_mut(ws_id, |ws| {
                    let hdl = ensure_hdl(ws)?;
                    let ep = match kind_tag {
                        "glow" => hdl.router.glow_riser_up(label, x, z, y_lo, y_hi, ef, et),
                        "glass" => hdl.router.glass_tower_up(label, x, z, y_lo, y_hi, ef, et),
                        _ => hdl.router.spiral_drop_down(label, x, z, y_hi, y_lo, ef, et),
                    }
                    .map_err(|e| format!("{op_name} {label}: {e}"))?;
                    Ok(json!({
                        "label": label,
                        "entry": [ep.entry.0, ep.entry.1, ep.entry.2],
                        "exit": [ep.exit.0, ep.exit.1, ep.exit.2],
                        "repeaters": ep.repeaters,
                        "delay_gt": ep.delay_gt
                    }))
                })
            }),
        });
    }

    reg.register(OpSpec {
        name: "hdl.equalize_delay",
        domain: "hdl",
        summary: "Insert extra game ticks of delay along an existing straight wire run by adjusting repeater delays.",
        tags: &["timing", "delay", "clock", "equalize"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["start", "dx", "dz", "extra_gt"],
            "properties": {
                "start": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "dx": { "type": "integer" },
                "dz": { "type": "integer" },
                "extra_gt": { "type": "integer", "minimum": 0 }
            }
        }),
        ts_sig: "(args: { start: P3; dx: number; dz: number; extra_gt: number }): { added_gt: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let start = parse_p3(args.get("start").ok_or("missing `start`")?, "start")?;
            let dx = args.get("dx").and_then(Value::as_i64).ok_or("missing `dx`")? as i32;
            let dz = args.get("dz").and_then(Value::as_i64).ok_or("missing `dz`")? as i32;
            let extra = args.get("extra_gt").and_then(Value::as_u64).ok_or("missing `extra_gt`")? as u32;
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let added = hdl
                    .router
                    .equalize_delay(start, dx, dz, extra)
                    .map_err(|e| format!("equalize_delay: {e}"))?;
                Ok(json!({ "added_gt": added }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.put_block",
        domain: "hdl",
        summary: "Place or replace a single block state on the HDL board (`replace=true` overwrites existing cells).",
        tags: &["block", "edit", "hdl"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["pos", "state"],
            "properties": {
                "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "state": { "type": "string" },
                "replace": { "type": "boolean", "default": false },
                "with_glass_floor": { "type": "boolean", "default": false },
                "label": { "type": "string" }
            }
        }),
        ts_sig: "(args: { pos: P3; state: string; replace?: boolean; with_glass_floor?: boolean; label?: string }): { ok: boolean }",
        handler: Arc::new(|sessions, ws_id, args| {
            let pos = parse_p3(args.get("pos").ok_or("missing `pos`")?, "pos")?;
            let state = args.get("state").and_then(Value::as_str).ok_or("missing `state`")?;
            let replace = args.get("replace").and_then(Value::as_bool).unwrap_or(false);
            let glass = args.get("with_glass_floor").and_then(Value::as_bool).unwrap_or(false);
            let label = args.get("label").and_then(Value::as_str);
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                if replace {
                    hdl.router.replace(pos, state).map_err(|e| e.to_string())?;
                } else if glass {
                    hdl.router.on(pos, state).map_err(|e| e.to_string())?;
                } else {
                    hdl.router.put(pos, state).map_err(|e| e.to_string())?;
                }
                if let Some(l) = label {
                    hdl.router.tile.build.labels.insert(pos, l.to_string());
                }
                Ok(json!({ "ok": true, "pos": [pos.0, pos.1, pos.2], "state": state }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.add_input",
        domain: "hdl",
        summary: "Place a named input lever pin on the HDL board (ready for Oscillator::mount or sim.poke).",
        tags: &["input", "lever", "pin", "clock"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name", "pos"],
            "properties": {
                "name": { "type": "string" },
                "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }
            }
        }),
        ts_sig: "(args: { name: string; pos: P3 }): { name: string; pos: P3 }",
        handler: Arc::new(|sessions, ws_id, args| {
            let name = args.get("name").and_then(Value::as_str).ok_or("missing `name`")?;
            let pos = parse_p3(args.get("pos").ok_or("missing `pos`")?, "pos")?;
            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                hdl.router.input(name, pos).map_err(|e| e.to_string())?;
                Ok(json!({ "name": name, "pos": [pos.0, pos.1, pos.2] }))
            })
        }),
    });

    // ---- 3. DRC, Timing, and Pin Inspection ----

    reg.register(OpSpec {
        name: "hdl.drc",
        domain: "hdl",
        summary: "Run full 3D redstone crosstalk DRC (`HORIZ` + `DIAG_UP`) on the HDL board.",
        tags: &["drc", "crosstalk", "verify", "check"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "default": 50 }
            }
        }),
        ts_sig: "(args?: { limit?: number }): { clean: boolean; crosstalk_pairs: number; issues: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            sessions.with_ws(ws_id, |ws| {
                let Some(hdl) = &ws.hdl else {
                    return Err("workspace has no HDL board".into());
                };
                let include_internal = args
                    .get("include_internal")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let issues = check_crosstalk(&hdl.router.tile);
                let mut pairs: BTreeSet<(String, String, String)> = BTreeSet::new();
                let mut detailed = Vec::new();
                let mut internal_skipped = 0usize;
                for iss in &issues {
                    let kind = format!("{:?}", iss.kind);
                    if !include_internal
                        && (kind == "UnlabeledDust"
                            || (iss.net.is_none() && iss.other_net.is_none()))
                    {
                        internal_skipped += 1;
                        continue;
                    }
                    let na = iss.net.as_deref().unwrap_or("<tile>").to_string();
                    let nb = iss.other_net.as_deref().unwrap_or("<tile>").to_string();
                    let (a, b) = if na <= nb {
                        (na.clone(), nb.clone())
                    } else {
                        (nb.clone(), na.clone())
                    };
                    if pairs.insert((kind.clone(), a, b)) && detailed.len() < limit {
                        detailed.push(json!({
                            "kind": kind,
                            "net_a": na,
                            "pos_a": [iss.pos.0, iss.pos.1, iss.pos.2],
                            "net_b": nb,
                            "pos_b": iss.other.map(|p| [p.0, p.1, p.2]),
                            "message": iss.message
                        }));
                    }
                }
                Ok(json!({
                    "clean": pairs.is_empty(),
                    "crosstalk_pairs": pairs.len(),
                    "internal_tile_notices": internal_skipped,
                    "issues": detailed
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.timing",
        domain: "hdl",
        summary: "Inspect cumulative `TimingBudget` critical paths, repeater counts, and wire lengths.",
        tags: &["timing", "sta", "critical_path", "delay"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "top_n": { "type": "integer", "default": 10 }
            }
        }),
        ts_sig: "(args?: { top_n?: number }): { nets: number; total_repeaters: number; max_delay_gt: number; top_paths: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let top_n = args.get("top_n").and_then(Value::as_u64).unwrap_or(10) as usize;
            sessions.with_ws(ws_id, |ws| {
                let Some(hdl) = &ws.hdl else {
                    return Err("workspace has no HDL board".into());
                };
                let tb = &hdl.router.timing;
                let top: Vec<Value> = tb
                    .critical_paths(top_n)
                    .into_iter()
                    .map(|n| {
                        json!({
                            "name": n.name,
                            "delay_gt": n.delay_gt,
                            "repeaters": n.repeaters,
                            "torches": n.torches,
                            "length": n.length
                        })
                    })
                    .collect();
                Ok(json!({
                    "nets": tb.nets().len(),
                    "total_repeaters": tb.total_repeaters(),
                    "total_torches": tb.total_torches(),
                    "total_length": tb.total_length(),
                    "max_delay_gt": tb.max_delay_gt(),
                    "top_paths": top
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.export_port",
        domain: "hdl",
        summary: "Export/publish a named module input or output port on this workspace (from explicit `pins` or forwarded from a placed instance) so other workspaces can import it via `hdl.place_workspace`.",
        tags: &["port", "export", "module", "interface", "compose"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name", "direction"],
            "properties": {
                "name": { "type": "string", "description": "Public port name (e.g. \"a\", \"y\", \"clk\")" },
                "direction": { "type": "string", "enum": ["in", "out"] },
                "pins": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "from_instance": { "type": "string", "description": "Forward pins from an existing placed instance on this board" },
                "from_port": { "type": "string", "description": "Port name on `from_instance` (defaults to `name`)" }
            }
        }),
        ts_sig: "(args: { name: string; direction: 'in'|'out'; pins?: P3[]; from_instance?: string; from_port?: string }): { port: string; direction: string; width: number; pins: P3[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let port_name = args
                .get("name")
                .and_then(Value::as_str)
                .ok_or("missing string `name`")?
                .to_string();
            let dir = args
                .get("direction")
                .and_then(Value::as_str)
                .ok_or("missing `direction` ('in' or 'out')")?;
            let is_in = match dir.to_ascii_lowercase().as_str() {
                "in" | "input" => true,
                "out" | "output" => false,
                other => return Err(format!("invalid direction {other:?}; expected 'in' or 'out'")),
            };
            let explicit_pins = args
                .get("pins")
                .map(|v| parse_p3_list(v, "pins"))
                .transpose()?;
            let from_inst = args.get("from_instance").and_then(Value::as_str);
            let from_port = args
                .get("from_port")
                .and_then(Value::as_str)
                .unwrap_or(&port_name);

            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let pts: Vec<Point> = if let Some(p) = explicit_pins {
                    p
                } else if let Some(iname) = from_inst {
                    let meta = hdl
                        .instances
                        .get(iname)
                        .ok_or_else(|| format!("unknown instance {iname:?}"))?;
                    let src = if is_in {
                        meta.inputs.get(from_port).or_else(|| meta.outputs.get(from_port))
                    } else {
                        meta.outputs.get(from_port).or_else(|| meta.inputs.get(from_port))
                    }
                    .ok_or_else(|| format!("instance {iname:?} has no port {from_port:?}"))?;
                    src.iter().map(|p| (p[0], p[1], p[2])).collect()
                } else {
                    return Err("hdl.export_port requires either `pins` or `from_instance`".into());
                };
                let pins_json: Vec<[i32; 3]> = pts.iter().map(|&(x, y, z)| [x, y, z]).collect();
                if is_in {
                    hdl.router.tile.inputs.insert(port_name.clone(), pts);
                } else {
                    hdl.router.tile.outputs.insert(port_name.clone(), pts);
                }
                Ok(json!({
                    "port": port_name,
                    "direction": if is_in { "in" } else { "out" },
                    "width": pins_json.len(),
                    "pins": pins_json
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.place_workspace",
        domain: "hdl",
        summary: "Instantiate another workspace (live or pinned named snapshot) as a reusable child module tile at `origin`, translating all its exported/instance pins to world coordinates and recording cross-project lineage.",
        tags: &["compose", "workspace", "module", "subcircuit", "multi-agent", "tile"],
        mutates: true,
        long_running: false,
        args_schema: common_tile_schema(json!({
            "source_workspace": { "type": "string", "description": "ID of the source workspace to instantiate" },
            "snapshot": { "type": "string", "description": "Optional pinned checkpoint label on `source_workspace`" },
            "include_instance_ports": { "type": "boolean", "description": "Inherit placed child instance ports when source workspace has no explicit exported ports (default: true when explicit ports are empty)" }
        })),
        ts_sig: "(args: { name: string; source_workspace: string; snapshot?: string; origin?: P3; mirror_x?: boolean; mirror_z?: boolean; include_instance_ports?: boolean }): PlacedTile & { source_workspace: string; source_revision: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let (inst, origin, mx, mz) = parse_placement_common(args)?;
            let src_ws = args
                .get("source_workspace")
                .and_then(Value::as_str)
                .ok_or("missing string `source_workspace`")?
                .to_string();
            if src_ws == ws_id {
                return Err("cannot instantiate a workspace inside itself".into());
            }
            let snap_label = args
                .get("snapshot")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let include_inst_ports = args.get("include_instance_ports").and_then(Value::as_bool);

            let (tile, src_rev, kind_tag) =
                sessions.extract_workspace_tile(&src_ws, snap_label.as_deref(), include_inst_ports)?;

            sessions.with_ws_mut(ws_id, |ws| {
                let hdl = ensure_hdl(ws)?;
                let mut placed =
                    place_tile_and_record(hdl, &inst, &kind_tag, tile, origin, mx, mz)?;
                ws.dependencies.push(WorkspaceDependency {
                    source_workspace: src_ws.clone(),
                    source_snapshot: snap_label.clone(),
                    source_revision: src_rev,
                    instance_name: inst.clone(),
                    origin: [origin.0, origin.1, origin.2],
                    embedded_at_ms: now_unix_ms(),
                });
                if let Some(obj) = placed.as_object_mut() {
                    obj.insert("source_workspace".into(), json!(src_ws));
                    obj.insert("source_snapshot".into(), json!(snap_label));
                    obj.insert("source_revision".into(), json!(src_rev));
                }
                Ok(placed)
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.sync_workspace",
        domain: "hdl",
        summary: "Refresh a previously placed workspace instance in-place from the latest revision (or a new snapshot) of its source workspace, clearing staleness without disturbing external routed wires.",
        tags: &["compose", "sync", "stale", "workspace", "multi-agent", "update"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["instance"],
            "properties": {
                "instance": { "type": "string", "description": "Instance name previously placed via hdl.place_workspace" },
                "snapshot": { "type": "string", "description": "Optional new snapshot label on source workspace (omit for latest live revision)" },
                "include_instance_ports": { "type": "boolean" }
            }
        }),
        ts_sig: "(args: { instance: string; snapshot?: string; include_instance_ports?: boolean }): PlacedTile & { synced_from_rev: number; synced_to_rev: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let inst_name = args
                .get("instance")
                .and_then(Value::as_str)
                .ok_or("hdl.sync_workspace requires string `instance`")?
                .to_string();
            let snap_override = args
                .get("snapshot")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let include_inst_ports = args.get("include_instance_ports").and_then(Value::as_bool);

            // 1. Read dependency & placement metadata
            let (src_ws, old_rev, origin, mx, mz) = sessions.with_ws(ws_id, |ws| {
                let dep = ws
                    .dependencies
                    .iter()
                    .find(|d| d.instance_name == inst_name)
                    .ok_or_else(|| format!("instance {inst_name:?} is not a workspace dependency"))?;
                let hdl = ws.hdl.as_ref().ok_or("workspace has no HDL board")?;
                let meta = hdl
                    .instances
                    .get(&inst_name)
                    .ok_or_else(|| format!("unknown instance {inst_name:?}"))?;
                Ok((
                    dep.source_workspace.clone(),
                    dep.source_revision,
                    (meta.origin[0], meta.origin[1], meta.origin[2]),
                    meta.mirror_x,
                    meta.mirror_z,
                ))
            })?;

            // 2. Extract fresh tile from source workspace
            let (tile, new_rev, kind_tag) =
                sessions.extract_workspace_tile(&src_ws, snap_override.as_deref(), include_inst_ports)?;

            // 3. Atomically swap the instance's blocks & pins in-place
            sessions.with_ws_mut(ws_id, |ws| {
                let backup = ws.capture_snapshot();
                let res = (|| -> Result<Value, String> {
                    let hdl = ensure_hdl(ws)?;
                    let old_meta = hdl
                        .instances
                        .remove(&inst_name)
                        .ok_or_else(|| format!("unknown instance {inst_name:?}"))?;

                    // Remove exact cells previously placed by this instance (preserving external wires)
                    for [x, y, z] in &old_meta.occupied_cells {
                        hdl.router.tile.build.cells.remove(&(*x, *y, *z));
                        hdl.router.tile.build.labels.remove(&(*x, *y, *z));
                    }
                    // Also remove stale prefixed pins on the board
                    let pfx = format!("{inst_name}.");
                    hdl.router.tile.inputs.retain(|k, _| !k.starts_with(&pfx));
                    hdl.router.tile.outputs.retain(|k, _| !k.starts_with(&pfx));

                    let mut placed =
                        place_tile_and_record(hdl, &inst_name, &kind_tag, tile, origin, mx, mz)?;

                    // Update dependency record to new revision & snapshot
                    if let Some(dep) = ws
                        .dependencies
                        .iter_mut()
                        .find(|d| d.instance_name == inst_name)
                    {
                        dep.source_revision = new_rev;
                        dep.source_snapshot = snap_override.clone();
                        dep.embedded_at_ms = now_unix_ms();
                    }
                    if let Some(obj) = placed.as_object_mut() {
                        obj.insert("source_workspace".into(), json!(src_ws));
                        obj.insert("source_snapshot".into(), json!(snap_override));
                        obj.insert("synced_from_rev".into(), json!(old_rev));
                        obj.insert("synced_to_rev".into(), json!(new_rev));
                    }
                    Ok(placed)
                })();
                if res.is_err() {
                    ws.restore_snapshot(backup);
                }
                res
            })
        }),
    });

    reg.register(OpSpec {
        name: "hdl.pins",
        domain: "hdl",
        summary: "Return all named input/output pin coordinates and placed tile instances on the HDL board.",
        tags: &["pins", "ports", "instances", "inspect"],
        mutates: false,
        long_running: false,
        args_schema: json!({ "type": "object", "properties": {} }),
        ts_sig: "(args?: {}): { inputs: Record<string, P3[]>; outputs: Record<string, P3[]>; instances: Record<string, any> }",
        handler: Arc::new(|sessions, ws_id, _args| sessions.with_ws(ws_id, |ws| Ok(ws.pins_json()))),
    });

    // Keep unused import clean if BoardRouter isn't referenced directly outside HdlBoardState:
    let _ = std::marker::PhantomData::<BoardRouter>;
}
