//! `sim.*` domain — vanilla-accurate live headless `mc-tick` simulation, lever/bus driving,
//! waveform recording, net tracing (`sim.trace_net`), and static `machine_graph` analysis.

use std::sync::Arc;

#[cfg(feature = "redstone-jit")]
pub(crate) mod jit;
#[cfg(feature = "live-wire-plans")]
mod cycles;

use serde_json::{json, Value};

use crate::domains::{parse_p3, parse_p3_list, tick_arg, MAX_SIM_TICKS};
use crate::registry::{OpRegistry, OpSpec};
use crate::session::{
    LiveSimState, SessionManager, WorkspaceEvent, WorkspaceKind, INLINE_PATCH_LIMIT,
};
use mc_tick::{Pos, StateId};
use nucleation::tick::TickSettleMode;

fn load_sim_into_workspace(
    sessions: &SessionManager,
    ws_id: &str,
    settle_ticks: u64,
    generated_board: bool,
    settle: TickSettleMode,
) -> Result<Value, String> {
    // Flattening an imported schematic to block states discards inventories
    // and saved comparator strengths. Keep the original structure for mc-tick.
    // HDL workspaces already have a compiled Build and its own probe offsets.
    #[allow(clippy::large_enum_variant)] // One short-lived value, matched right below.
    enum Source {
        Board(nucleation_hdl::Build),
        Schematic(nucleation::UniversalSchematic),
    }
    let source = sessions.with_ws(ws_id, |ws| {
        if ws.block_count() == 0 {
            return Err("cannot load simulation: workspace has 0 blocks".into());
        }
        Ok(match ws.kind {
            crate::session::WorkspaceKind::Hdl => Source::Board(ws.materialized_build()),
            crate::session::WorkspaceKind::Schematic if generated_board => {
                // Opt in only for entity-free generated circuits. Preserve the
                // inventory-aware schematic path for ordinary imports.
                let bb = ws.schematic.get_bounding_box();
                let span = |lo: i32, hi: i32| i128::from(hi) - i128::from(lo) + 9;
                let cells = span(bb.min.0, bb.max.0) * span(bb.min.1, bb.max.1)
                    * span(bb.min.2, bb.max.2);
                if cells > 64_000_000 || ws.block_count() > 1_500_000 {
                    return Err("generated board exceeds 64M padded cells or 1.5M blocks".into());
                }
                if !ws.schematic.get_block_entities_as_list().is_empty()
                    || !ws.schematic.get_entities_as_list().is_empty()
                {
                    return Err("generated boards cannot contain entities or block entities".into());
                }
                Source::Board(ws.materialized_build())
            }
            crate::session::WorkspaceKind::Schematic => Source::Schematic(ws.schematic.clone()),
        })
    })?;
    let (lo, mut sim) = match source {
        Source::Board(build) => {
            let lo = build.bounds().0;
            (lo, nucleation_hdl::verify::simulate(&build, settle_ticks)?.sim)
        }
        Source::Schematic(schematic) => {
            use nucleation::tick::from_schematic_cropped;
            let extra = nucleation_hdl::verify::extra_states();
            let states: Vec<_> = extra.iter().map(String::as_str).collect();
            let (mut sim, origin) =
                from_schematic_cropped(&schematic, settle, &states)
                    .map_err(|e| e.to_string())?;
            sim.run_until_quiescent(settle_ticks);
            ((origin.x, origin.y, origin.z), sim)
        }
    };
    sim.discard_recording();
    let quiescent = sim.is_quiescent();

    sessions.with_ws_mut(ws_id, |ws| {
        let prev_watches = ws
            .sim
            .as_ref()
            .map(|s| s.watches.clone())
            .unwrap_or_default();
        let state = LiveSimState::new(sim, lo, prev_watches);
        let watches = state.sample_watches();
        ws.sim = Some(state);
        ws.sim_dirty = false;
        Ok(json!({
            "loaded": true,
            "blocks": ws.block_count(),
            "offset": [lo.0, lo.1, lo.2],
            "settle_ticks": settle_ticks,
            "quiescent": quiescent,
            "tick": 0,
            "watches": watches
        }))
    })
}

/// How a build enters the world: `placement` or `quiet`.
pub(super) fn settle_arg(args: &Value, default: TickSettleMode) -> Result<TickSettleMode, String> {
    match args["settle"].as_str() {
        None => Ok(default),
        Some("placement") => Ok(TickSettleMode::Placement),
        Some("quiet") => Ok(TickSettleMode::Quiet),
        Some(other) => Err(format!("`settle` must be quiet or placement, got {other:?}")),
    }
}

/// The id of `descriptor`, giving it a behaviour first if the simulation was loaded without it.
///
/// Behaviours are looked up by state id in a table built at load time. A state interned later has
/// no row there, and the first neighbour update to reach such a block reads past the end.
fn live_state(s: &mut LiveSimState, kind: WorkspaceKind, descriptor: &str) -> Result<StateId, String> {
    let descriptor = match s.sim.registry().get(descriptor) {
        Some(_) => descriptor.to_string(),
        None => super::slime::full_state(descriptor)?,
    };
    let known = s.sim.registry().len();
    let id = s
        .sim
        .registry_mut()
        .intern(&descriptor)
        .map_err(|e| format!("invalid block state {descriptor:?}: {e}"))?;
    if s.sim.registry().len() > known {
        // The states it turns into need a row as well: a piston extends.
        mc_tick::intern_companions(s.sim.registry_mut());
        // Dust updates in an order that depends on where the build stands. Boards are loaded at
        // the origin, schematics where they were authored.
        let origin = match kind {
            WorkspaceKind::Hdl => Pos::new(0, 0, 0),
            WorkspaceKind::Schematic => Pos::new(s.offset.0, s.offset.1, s.offset.2),
        };
        let mut table = std::mem::take(s.sim.behaviours_mut());
        mc_tick::register_all_at(s.sim.registry_mut(), &mut table, origin);
        *s.sim.behaviours_mut() = table;
        let ((solid, friction, height, web), (water, bubbles), lava, (rails, conductors)) =
            mc_tick::vanilla::environment_tables(s.sim.registry());
        s.sim.set_physics_tables(solid, friction, height, web);
        s.sim.set_fluid_tables(water, bubbles);
        s.sim.set_lava_table(lava);
        s.sim.set_rail_tables(rails, conductors);
    }
    if id != StateId::AIR && !s.sim.behaviours().is_registered(id) {
        return Err(format!("the simulator has no behaviour for {descriptor}"));
    }
    Ok(id)
}

mod sequence;
mod pulse;

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "sim",
        "Vanilla-accurate headless mc-tick simulation: load, step, poke levers/blocks, drive/read multi-bit buses, trace nets, record waveforms, and machine_graph analysis.",
    );

    #[cfg(feature = "redstone-jit")]
    jit::register(reg);

    #[cfg(feature = "live-wire-plans")]
    cycles::register(reg);

    #[cfg(feature = "live-wire-plans")]
    reg.register(OpSpec {
        name: "sim.wire_plans",
        domain: "sim",
        summary: "Inspect or toggle local dust wiring plans without advancing time. Disabling clears the cache and its counters.",
        tags: &["sim", "mc-tick", "performance"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": { "enabled": { "type": "boolean" } }
        }),
        ts_sig: "(args?: { enabled?: boolean }): { enabled: boolean; active: number; builds: number; invalidations: number; table_bytes: number; tick: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            sessions.with_ws_mut(ws_id, |ws| {
                let s = ws.sim.as_mut().ok_or("simulation not loaded; call `sim.load` first")?;
                if let Some(flag) = args.get("enabled") {
                    let enabled = flag.as_bool().ok_or("expected a boolean for `enabled`")?;
                    s.sim.world_mut().set_live_wire_plans(enabled);
                }
                let stats = s.sim.world().live_wire_plan_stats();
                Ok(json!({
                    "enabled": stats.enabled,
                    "active": stats.builds - stats.invalidations,
                    "builds": stats.builds,
                    "invalidations": stats.invalidations,
                    "table_bytes": stats.table_bytes,
                    "tick": s.tick
                }))
            })
        }),
    });

    sequence::register(reg);
    pulse::register(reg);
    reg.register(OpSpec {
        name: "sim.load",
        domain: "sim",
        summary: "Load the workspace's current geometry into a live mc-tick simulation and run initial settling.",
        tags: &["sim", "mc-tick", "load", "reset"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "generated_board": { "type":"boolean", "default":false, "description":"Use the HDL verifier for entity-free generated schematics up to 64M padded cells and 1.5M blocks." },
                "settle_ticks": { "type": "integer", "default": 200, "minimum": 0 },
                "settle": { "type": "string", "enum": ["placement", "quiet"], "default": "placement", "description": "placement runs the updates of pasting the build, which fires every observer once. quiet starts it at rest, which is what a flying machine needs. Boards always use placement." }
            }
        }),
        ts_sig: "(args?: { settle_ticks?: number; settle?: 'placement'|'quiet'; generated_board?: boolean }): { loaded: boolean; blocks: number; quiescent: boolean; tick: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let ticks = tick_arg(args, "settle_ticks", 200)?;
            let settle = settle_arg(args, TickSettleMode::Placement)?;
            load_sim_into_workspace(sessions, ws_id, ticks, args["generated_board"].as_bool().unwrap_or(false), settle)
        }),
    });

    reg.register(OpSpec {
        name: "sim.step",
        domain: "sim",
        summary: "Advance the live simulation by `ticks` game ticks and sample all watched buses. Set `fast: true` on static circuits (no pistons/observers/entities) to compile and step via TickGraph at ~1M ticks/s.",
        tags: &["sim", "step", "tick", "clock"],
        mutates: false,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "required": ["ticks"],
            "properties": {
                "ticks": { "type": "integer", "minimum": 1, "maximum": 10000000 },
                "fast": { "type": "boolean", "default": false, "description": "Accelerate static redstone builds via compiled TickGraph (~1M ticks/s) and sync changed gates back to the viewport." }
            }
        }),
        ts_sig: "(args: { ticks: number; fast?: boolean }): { tick: number; advanced: number; quiescent: boolean; engine: string; ticks_per_sec?: number; watches: Record<string, any> }",
        handler: Arc::new(|sessions, ws_id, args| {
            let ticks = args
                .get("ticks")
                .and_then(Value::as_u64)
                .ok_or("missing integer `ticks`")?;
            if ticks > MAX_SIM_TICKS {
                return Err(format!("`ticks` is {ticks}; the limit is {MAX_SIM_TICKS}"));
            }
            let fast = args.get("fast").and_then(Value::as_bool).unwrap_or(false);
            let t0 = std::time::Instant::now();
            let (rev, tick, quiescent, engine, watches, delta, blocks) =
                sessions.with_ws_mut(ws_id, |ws| {
                    let rev = ws.revision;
                    let s = ws
                        .sim
                        .as_mut()
                        .ok_or("simulation not loaded; call `sim.load` first")?;
                    #[allow(unused_mut)]
                    let mut engine = "mc-tick";
                    #[allow(unused_mut)]
                    let mut is_quiescent;
                    #[cfg(feature = "redstone-jit")]
                    if fast {
                        if s.tick_graph.is_none() {
                            let tg = mc_tick_jit::TickGraph::compile(&s.sim)
                                .map_err(|e| format!("TickGraph fast mode unavailable: {e}"))?;
                            s.tick_graph = Some(tg);
                        }
                        let tg = s.tick_graph.as_mut().unwrap();
                        tg.run(ticks);
                        is_quiescent = tg.is_quiescent();
                        tg.sync_to_sim(&mut s.sim);
                        engine = "tick_graph";
                    } else {
                        s.tick_graph = None;
                        s.sim.run(ticks);
                        is_quiescent = s.sim.is_quiescent();
                    }
                    #[cfg(not(feature = "redstone-jit"))]
                    {
                        if fast {
                            return Err("fast TickGraph mode requires `redstone-jit` feature".into());
                        }
                        s.sim.run(ticks);
                        is_quiescent = s.sim.is_quiescent();
                    }
                    s.tick += ticks;
                    let (delta, blocks) = s.take_delta(INLINE_PATCH_LIMIT);
                    let w = s.sample_watches();
                    if !w.is_empty() {
                        if s.wave.len() >= 1024 {
                            s.wave.remove(0);
                        }
                        s.wave.push(json!({ "tick": s.tick, "watches": w }));
                    }
                    Ok((rev, s.tick, is_quiescent, engine, w, delta, blocks))
                })?;
            let elapsed_s = t0.elapsed().as_secs_f64().max(1e-9);
            sessions.emit(WorkspaceEvent::SimStepped {
                id: ws_id.to_string(),
                tick,
                watches: watches.clone(),
                changed_blocks: delta.changed_blocks,
                dirty_chunks: delta.dirty_chunks.clone(),
            });
            if delta.changed_blocks > 0 {
                sessions.emit(WorkspaceEvent::BlocksDelta {
                    id: ws_id.to_string(),
                    rev,
                    op: "sim.step".to_string(),
                    source: "sim".to_string(),
                    blocks,
                    changed_blocks: delta.changed_blocks,
                    dirty_chunks: delta.dirty_chunks.clone(),
                    truncated: delta.truncated,
                    set_blocks: delta.set_blocks,
                });
            }
            Ok(json!({
                "tick": tick,
                "advanced": ticks,
                "quiescent": quiescent,
                "engine": engine,
                "ticks_per_sec": (ticks as f64 / elapsed_s).round() as u64,
                "changed_blocks": delta.changed_blocks,
                "dirty_chunks": delta.dirty_chunks.len(),
                "watches": watches
            }))
        }),
    });

    reg.register(OpSpec {
        name: "sim.step_until",
        domain: "sim",
        summary: "Step until quiescent or until a watched bus equals a target value (up to `max_ticks`).",
        tags: &["sim", "settle", "wait", "quiescent"],
        mutates: false,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "properties": {
                "quiescent": { "type": "boolean", "default": true },
                "watch": { "type": "string" },
                "equals": { "type": "integer" },
                "max_ticks": { "type": "integer", "default": 1000 }
            }
        }),
        ts_sig: "(args?: { quiescent?: boolean; watch?: string; equals?: number; max_ticks?: number }): { met: boolean; ticks_run: number; tick: number; watches: Record<string, any> }",
        handler: Arc::new(|sessions, ws_id, args| {
            let max_ticks = tick_arg(args, "max_ticks", 1000)?;
            let watch_name = args.get("watch").and_then(Value::as_str);
            let target_eq = args.get("equals").and_then(Value::as_u64);
            sessions.with_ws_mut(ws_id, |ws| {
                let s = ws
                    .sim
                    .as_mut()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                let start_tick = s.tick;
                let mut met = false;
                if let (Some(wname), Some(want)) = (watch_name, target_eq) {
                    let pins = s
                        .watches
                        .get(wname)
                        .cloned()
                        .ok_or_else(|| format!("unknown watch {wname:?}"))?;
                    for _ in 0..max_ticks {
                        if s.read_bus(&pins).0 == want {
                            met = true;
                            break;
                        }
                        s.sim.run(1);
                        s.tick += 1;
                    }
                    #[cfg(feature = "redstone-jit")]
                    {
                        s.tick_graph = None;
                    }
                    if !met && s.read_bus(&pins).0 == want {
                        met = true;
                    }
                } else {
                    for _ in 0..max_ticks {
                        if s.sim.is_quiescent() {
                            met = true;
                            break;
                        }
                        s.sim.run(1);
                        s.tick += 1;
                    }
                    #[cfg(feature = "redstone-jit")]
                    {
                        s.tick_graph = None;
                    }
                    if s.sim.is_quiescent() {
                        met = true;
                    }
                }
                let watches = s.sample_watches();
                let (delta, blocks) = s.take_delta(INLINE_PATCH_LIMIT);
                let tick = s.tick;
                let ticks_run = s.tick - start_tick;
                let quiescent = s.sim.is_quiescent();
                Ok((
                    ws.revision,
                    tick,
                    ticks_run,
                    met,
                    quiescent,
                    watches,
                    delta,
                    blocks,
                ))
            })
            .map(|(rev, tick, ticks_run, met, quiescent, watches, delta, blocks)| {
                if delta.changed_blocks > 0 {
                    sessions.emit(WorkspaceEvent::BlocksDelta {
                        id: ws_id.to_string(),
                        rev,
                        op: "sim.step_until".to_string(),
                        source: "sim".to_string(),
                        blocks,
                        changed_blocks: delta.changed_blocks,
                        dirty_chunks: delta.dirty_chunks.clone(),
                        truncated: delta.truncated,
                        set_blocks: delta.set_blocks,
                    });
                }
                json!({
                    "met": met,
                    "ticks_run": ticks_run,
                    "tick": tick,
                    "quiescent": quiescent,
                    "changed_blocks": delta.changed_blocks,
                    "dirty_chunks": delta.dirty_chunks.len(),
                    "watches": watches
                })
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.poke",
        domain: "sim",
        summary: "Interact with a block in the live simulation (`action='use'` right-clicks levers/buttons/note-blocks; `action='set_block'` sets a state).",
        tags: &["sim", "poke", "lever", "use", "input"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["pos"],
            "properties": {
                "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "action": { "type": "string", "enum": ["use", "set_block"], "default": "use" },
                "state": { "type": "string" }
            }
        }),
        ts_sig: "(args: { pos: P3; action?: 'use'|'set_block'; state?: string }): { pos: P3; state: string }",
        handler: Arc::new(|sessions, ws_id, args| {
            let (x, y, z) = parse_p3(args.get("pos").ok_or("missing `pos`")?, "pos")?;
            let action = args.get("action").and_then(Value::as_str).unwrap_or("use");
            sessions.with_ws_mut(ws_id, |ws| {
                let s = ws
                    .sim
                    .as_mut()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                let p = s.to_sim_pos(x, y, z);
                match action {
                    "use" => {
                        s.sim.use_block(p);
                        #[cfg(feature = "redstone-jit")]
                        if let Some(tg) = s.tick_graph.as_mut() {
                            if tg.use_block(p).is_err() {
                                s.tick_graph = None;
                            }
                        }
                    }
                    "set_block" => {
                        let st = args
                            .get("state")
                            .and_then(Value::as_str)
                            .ok_or("action='set_block' requires `state`")?;
                        let sid = live_state(s, ws.kind, st)?;
                        s.sim.place_block(p, sid);
                        #[cfg(feature = "redstone-jit")]
                        {
                            s.tick_graph = None;
                        }
                    }
                    other => return Err(format!("unknown poke action {other:?}")),
                }
                // Poking can replace a component or change a comparator's mode.
                #[cfg(feature = "redstone-jit")]
                {
                    s.compiled = Default::default();
                }
                let after = s.block(x, y, z).to_string();
                let bit = s.read_bit(x, y, z);
                let (delta, blocks) = s.take_delta(INLINE_PATCH_LIMIT);
                Ok((ws.revision, after, bit, delta, blocks))
            })
            .map(|(rev, after, bit, delta, blocks)| {
                if delta.changed_blocks > 0 {
                    sessions.emit(WorkspaceEvent::BlocksDelta {
                        id: ws_id.to_string(),
                        rev,
                        op: "sim.poke".to_string(),
                        source: "sim".to_string(),
                        blocks,
                        changed_blocks: delta.changed_blocks,
                        dirty_chunks: delta.dirty_chunks,
                        truncated: delta.truncated,
                        set_blocks: delta.set_blocks,
                    });
                }
                json!({ "pos": [x, y, z], "state": after, "bit": bit })
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.set_bus",
        domain: "sim",
        summary: "Drive a multi-bit lever bus to `value` using proper lever-toggle (`use_block`) discipline and optional settle.",
        tags: &["sim", "bus", "drive", "lever", "input"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["pins", "value"],
            "properties": {
                "pins": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } },
                "value": { "type": "integer", "minimum": 0 },
                "settle_ticks": { "type": "integer", "default": 40 }
            }
        }),
        ts_sig: "(args: { pins: P3[]; value: number; settle_ticks?: number }): { toggled: number; value: number; tick: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let pins = parse_p3_list(args.get("pins").ok_or("missing `pins`")?, "pins")?;
            let value = args.get("value").and_then(Value::as_u64).ok_or("missing `value`")?;
            let settle = tick_arg(args, "settle_ticks", 40)?;
            sessions.with_ws_mut(ws_id, |ws| {
                let s = ws
                    .sim
                    .as_mut()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                let mut toggled = 0usize;
                for (i, &(x, y, z)) in pins.iter().enumerate() {
                    let want = i < 64 && ((value >> i) & 1) != 0;
                    let cur = s.powered(x, y, z).unwrap_or_else(|| s.read_bit(x, y, z));
                    if cur != want {
                        let p = s.to_sim_pos(x, y, z);
                        #[cfg(feature = "redstone-jit")]
                        if !s.block(x, y, z).starts_with("minecraft:lever[") {
                            s.compiled = Default::default();
                        }
                        s.sim.use_block(p);
                        toggled += 1;
                    }
                }
                if settle > 0 {
                    s.sim.run(settle);
                    s.tick += settle;
                    #[cfg(feature = "redstone-jit")]
                    {
                        s.tick_graph = None;
                    }
                } else {
                    #[cfg(feature = "redstone-jit")]
                    if toggled > 0 {
                        s.tick_graph = None;
                    }
                }
                let p_arr: Vec<[i32; 3]> = pins.iter().map(|&(x, y, z)| [x, y, z]).collect();
                let (actual, _) = s.read_bus(&p_arr);
                let (delta, blocks) = s.take_delta(INLINE_PATCH_LIMIT);
                let tick = s.tick;
                Ok((ws.revision, toggled, actual, tick, delta, blocks))
            })
            .map(|(rev, toggled, actual, tick, delta, blocks)| {
                if delta.changed_blocks > 0 {
                    sessions.emit(WorkspaceEvent::BlocksDelta {
                        id: ws_id.to_string(),
                        rev,
                        op: "sim.set_bus".to_string(),
                        source: "sim".to_string(),
                        blocks,
                        changed_blocks: delta.changed_blocks,
                        dirty_chunks: delta.dirty_chunks,
                        truncated: delta.truncated,
                        set_blocks: delta.set_blocks,
                    });
                }
                json!({
                    "toggled": toggled,
                    "value": actual,
                    "hex": format!("{actual:#x}"),
                    "tick": tick
                })
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.read",
        domain: "sim",
        summary: "Read the live block state, redstone power level, and logical bit at a single coordinate.",
        tags: &["sim", "read", "probe", "power"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["pos"],
            "properties": {
                "pos": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }
            }
        }),
        ts_sig: "(args: { pos: P3 }): { pos: P3; state: string; power: number; bit: boolean }",
        handler: Arc::new(|sessions, ws_id, args| {
            let (x, y, z) = parse_p3(args.get("pos").ok_or("missing `pos`")?, "pos")?;
            sessions.with_ws(ws_id, |ws| {
                let s = ws
                    .sim
                    .as_ref()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                Ok(json!({
                    "pos": [x, y, z],
                    "state": s.block(x, y, z),
                    "power": s.power(x, y, z),
                    "powered": s.powered(x, y, z),
                    "lit": s.lit(x, y, z),
                    "bit": s.read_bit(x, y, z)
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.read_bus",
        domain: "sim",
        summary: "Sample a multi-bit bus (LSB first) as an integer, hex string, and bit array.",
        tags: &["sim", "read", "bus", "probe"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["pins"],
            "properties": {
                "pins": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } }
            }
        }),
        ts_sig: "(args: { pins: P3[] }): { value: number; hex: string; bits: boolean[]; width: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let pins = parse_p3_list(args.get("pins").ok_or("missing `pins`")?, "pins")?;
            let p_arr: Vec<[i32; 3]> = pins.into_iter().map(|(x, y, z)| [x, y, z]).collect();
            sessions.with_ws(ws_id, |ws| {
                let s = ws
                    .sim
                    .as_ref()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                let (v, bits) = s.read_bus(&p_arr);
                Ok(json!({
                    "value": v,
                    "hex": format!("{v:#x}"),
                    "width": p_arr.len(),
                    "bits": bits
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.watch",
        domain: "sim",
        summary: "Register a named multi-bit bus probe sampled automatically on every `sim.step`.",
        tags: &["sim", "watch", "probe", "wave"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["name", "pins"],
            "properties": {
                "name": { "type": "string" },
                "pins": { "type": "array", "items": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 } }
            }
        }),
        ts_sig: "(args: { name: string; pins: P3[] }): { name: string; value: number; hex: string }",
        handler: Arc::new(|sessions, ws_id, args| {
            let name = args.get("name").and_then(Value::as_str).ok_or("missing `name`")?;
            let pins: Vec<[i32; 3]> = parse_p3_list(args.get("pins").ok_or("missing `pins`")?, "pins")?
                .into_iter()
                .map(|(x, y, z)| [x, y, z])
                .collect();
            sessions.with_ws_mut(ws_id, |ws| {
                let s = ws
                    .sim
                    .as_mut()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                let (v, _) = s.read_bus(&pins);
                s.watches.insert(name.to_string(), pins);
                Ok(json!({ "name": name, "value": v, "hex": format!("{v:#x}") }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.wave",
        domain: "sim",
        summary: "Return recorded waveform samples for watched buses (optionally clearing the buffer).",
        tags: &["sim", "wave", "trace", "history"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "default": 64 },
                "clear": { "type": "boolean", "default": false }
            }
        }),
        ts_sig: "(args?: { limit?: number; clear?: boolean }): { samples: any[] }",
        handler: Arc::new(|sessions, ws_id, args| {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(64) as usize;
            let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(false);
            sessions.with_ws_mut(ws_id, |ws| {
                let s = ws
                    .sim
                    .as_mut()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                let start = s.wave.len().saturating_sub(limit);
                let out = s.wave[start..].to_vec();
                if clear {
                    s.wave.clear();
                }
                Ok(json!({ "count": out.len(), "samples": out }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.trace_net",
        domain: "sim",
        summary: "Pinpoint signal dropouts along a labeled HDL net (reports on/off counts, first/last powered cells, and first unpowered cell).",
        tags: &["sim", "debug", "trace", "net", "fault"],
        mutates: false,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["label"],
            "properties": {
                "label": { "type": "string" }
            }
        }),
        ts_sig: "(args: { label: string }): { label: string; total: number; on: number; off: number; first_on: P3|null; last_on: P3|null; first_off: any }",
        handler: Arc::new(|sessions, ws_id, args| {
            let label = args.get("label").and_then(Value::as_str).ok_or("missing `label`")?;
            sessions.with_ws(ws_id, |ws| {
                let hdl = ws.hdl.as_ref().ok_or("trace_net requires an HDL workspace")?;
                let s = ws
                    .sim
                    .as_ref()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                let mut pts: Vec<(i32, i32, i32)> = hdl
                    .router
                    .tile
                    .build
                    .labels
                    .iter()
                    .filter(|(_, l)| l.as_str() == label)
                    .map(|(&p, _)| p)
                    .collect();
                pts.sort();
                let mut on_pts = Vec::new();
                let mut off_pts = Vec::new();
                for p in &pts {
                    if s.read_bit(p.0, p.1, p.2) {
                        on_pts.push(*p);
                    } else {
                        off_pts.push(*p);
                    }
                }
                let first_off = off_pts.first().map(|&(x, y, z)| {
                    json!({ "pos": [x, y, z], "state": s.block(x, y, z) })
                });
                Ok(json!({
                    "label": label,
                    "total": pts.len(),
                    "on": on_pts.len(),
                    "off": off_pts.len(),
                    "first_on": on_pts.first().map(|&(x, y, z)| [x, y, z]),
                    "last_on": on_pts.last().map(|&(x, y, z)| [x, y, z]),
                    "first_off": first_off
                }))
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.machine_graph",
        domain: "sim",
        summary: "Run static mc-tick MachineGraph analysis of pistons, observers, and power sources.",
        tags: &["sim", "piston", "observer", "graph", "analysis"],
        mutates: false,
        long_running: false,
        args_schema: json!({ "type": "object", "properties": {} }),
        ts_sig: "(args?: {}): { devices: Array<{ id: number; pos: P3; kind: string; facing: string; push: P3[]; pull: P3[]; [k: string]: any }>; edges: Array<{ kind: string; from: string; to: string }>; groups: Array<{ id: number; cells: P3[] }>; engines: Array<{ devices: number[]; cells: P3[] }>; payload: P3[]; dead_weight: P3[]; rejected: boolean; rejections: any[]; [k: string]: any }",
        handler: Arc::new(|sessions, ws_id, _args| {
            sessions.with_ws(ws_id, |ws| {
                let s = ws
                    .sim
                    .as_ref()
                    .ok_or("simulation not loaded; call `sim.load` first")?;
                let mut scratch = s.sim.registry().clone();
                let mut table = mc_tick::BehaviourTable::default();
                let rules = mc_tick::register_all_at(&mut scratch, &mut table, mc_tick::Pos::new(0, 0, 0));
                let graph = mc_tick::machine_graph::analyse(s.sim.world(), s.sim.registry(), &rules);
                let mut parsed: Value = serde_json::from_str(&graph.to_json())
                    .map_err(|e| format!("decode machine graph: {e}"))?;
                to_workspace_positions(&mut parsed, s.offset);
                Ok(parsed)
            })
        }),
    });
}

/// The analysis reports positions in the simulation's own coordinates. Move them to the
/// workspace's, which every other operation takes. Other lists of numbers in the graph
/// (`kickers`, an engine's `devices`) are ids, so positions are found by field name.
fn to_workspace_positions(graph: &mut Value, offset: (i32, i32, i32)) {
    fn shift(v: &mut Value, offset: [i64; 3]) {
        let Some(items) = v.as_array_mut() else { return };
        for (i, item) in items.iter_mut().enumerate() {
            if let Some(n) = item.as_i64() {
                *item = json!(n + offset[i % 3]);
            } else {
                shift(item, offset);
            }
        }
    }
    let by = [offset.0.into(), offset.1.into(), offset.2.into()];
    match graph {
        Value::Object(fields) => {
            for (key, value) in fields {
                match key.as_str() {
                    "pos" | "cells" | "push" | "pull" | "influence" | "payload" | "dead_weight" => {
                        shift(value, by)
                    }
                    _ => to_workspace_positions(value, offset),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                to_workspace_positions(item, offset);
            }
        }
        _ => {}
    }
}
