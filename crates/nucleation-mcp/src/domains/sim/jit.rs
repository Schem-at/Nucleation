//! Private compiled queries. Never drive or step the live world.
use super::*;
use mc_tick::Pos;
use mc_tick_jit::{Clocked, Native, Snapshot};
use parking_lot::Mutex;
use std::time::Instant;

pub(crate) type Cache = Arc<Mutex<Option<Readout>>>;
pub(crate) struct Readout {
    handle: String,
    inputs: usize,
    outputs: usize,
    ops: usize,
    machine: Machine,
}
enum Machine {
    Combinational(Box<Native>),
    Sequential(Box<Clocked>),
}

fn clean(ws: &crate::session::Workspace) -> Result<&LiveSimState, String> {
    if ws.sim_dirty {
        return Err("load current geometry with sim.load first".into());
    }
    ws.sim.as_ref().ok_or_else(|| "call sim.load first".into())
}

fn pin(v: &Value, key: &str, offset: (i32, i32, i32)) -> Result<Pos, String> {
    let [x, y, z]: [i32; 3] =
        serde_json::from_value(v.clone()).map_err(|_| format!("bad {key} coordinate"))?;
    let rel = |a: i32, b| a.checked_sub(b).ok_or("coordinate overflow");
    Ok(Pos::new(
        rel(x, offset.0)?,
        rel(y, offset.1)?,
        rel(z, offset.2)?,
    ))
}

fn pins(args: &Value, key: &str, offset: (i32, i32, i32)) -> Result<Vec<Pos>, String> {
    let array = args[key]
        .as_array()
        .ok_or_else(|| format!("expected {key} array"))?;
    if array.len() > 8192 {
        return Err("too many pins".into());
    }
    array.iter().map(|v| pin(v, key, offset)).collect()
}
fn compile(
    sessions: &SessionManager,
    id: &str,
    args: &Value,
    clocked: bool,
) -> Result<Value, String> {
    let start = Instant::now();
    let (snap, offset, cache) = sessions.with_ws(id, |w| {
        let live = clean(w)?;
        let world = live.sim.world();
        if world.bounds().volume() > 16_000_000 || world.non_air_count() > 500_000 {
            return Err("world exceeds settled compilation budget".into());
        }
        Ok((
            Snapshot::capture(&live.sim)?,
            live.offset,
            live.compiled.clone(),
        ))
    })?;
    let inputs = pins(args, "inputs", offset)?;
    let outputs = pins(args, "probes", offset)?;
    let (machine, ops, mut result) = if clocked {
        let clock = pin(&args["clock"], "clock", offset)?;
        let code = snap.compile_clocked(&inputs, clock, &outputs)?;
        let result = json!({"storage_elements":code.storage_elements(),"code_bytes":code.code_bytes(),"compile_us":start.elapsed().as_micros()});
        let ops = code.operations();
        (Machine::Sequential(Box::new(code)), ops, result)
    } else {
        let plan = snap.compile(&inputs, &outputs)?;
        let ops = plan.operations();
        let trace_us = start.elapsed().as_micros();
        let start = Instant::now();
        let simd = args
            .get("simd")
            .map_or(Ok(true), |v| v.as_bool().ok_or("expected boolean simd"))?;
        let code = if simd {
            Native::compile_simd(plan)?
        } else {
            Native::compile(plan)?
        };
        let result = json!({"simd":simd,"code_bytes":code.code_bytes(),"trace_us":trace_us,"jit_us":start.elapsed().as_micros()});
        (Machine::Combinational(Box::new(code)), ops, result)
    };
    let handle = uuid::Uuid::new_v4().to_string();
    let readout = Readout {
        handle: handle.clone(),
        inputs: inputs.len(),
        outputs: outputs.len(),
        ops,
        machine,
    };
    let mut slot = cache.try_lock().ok_or("compiled readout busy")?;
    sessions.with_ws(id, |w| {
        if !Arc::ptr_eq(&cache, &clean(w)?.compiled) {
            return Err("simulation changed during compilation".into());
        }
        Ok(())
    })?;
    *slot = Some(readout);
    result["handle"] = json!(handle);
    result["ops"] = json!(ops);
    result["inputs"] = json!(inputs.len());
    result["probes"] = json!(outputs.len());
    Ok(result)
}
fn evaluate(
    sessions: &SessionManager,
    id: &str,
    args: &Value,
    clocked: bool,
) -> Result<Value, String> {
    let handle = args["handle"].as_str().ok_or("expected handle")?;
    let rows = args["rows"].as_array().ok_or("expected rows")?;
    let cache = sessions.with_ws(id, |w| Ok(clean(w)?.compiled.clone()))?;
    let mut slot = cache.lock();
    let r = slot
        .as_mut()
        .filter(|s| s.handle == handle)
        .ok_or("stale handle, call sim.compile_settled")?;
    if rows.is_empty()
        || rows.len() > 4096
        || rows.len() * (r.inputs + r.outputs) > 2_000_000
        || rows.len() * r.ops > if clocked { 75_000_000 } else { 150_000_000 }
    {
        return Err("expected a nonempty batch within the settled evaluation budget".into());
    }
    let mut bits = Vec::with_capacity(rows.len() * r.inputs);
    let mut out = vec![0; rows.len() * r.outputs];
    let mut results = Vec::with_capacity(rows.len());
    let start = Instant::now();
    for row in rows {
        let v = row.as_str().ok_or("expected bit string")?;
        if v.len() != r.inputs {
            return Err(format!("expected {} input bits per row", r.inputs));
        }
        for c in v.bytes() {
            bits.push(match c {
                b'0' => false,
                b'1' => true,
                _ => return Err("only 0 and 1 are valid inputs".into()),
            });
        }
    }
    // Validate every row before changing any register, including on reset.
    match (&mut r.machine, clocked) {
        (Machine::Combinational(code), false) => code.evaluate_many(rows.len(), &bits, &mut out)?,
        (Machine::Sequential(code), true) => {
            if args
                .get("reset")
                .map_or(Ok(false), |v| v.as_bool().ok_or("expected boolean reset"))?
            {
                code.reset()
            }
            for (i, row) in out.chunks_exact_mut(r.outputs).enumerate() {
                let data = &bits[i * r.inputs..(i + 1) * r.inputs];
                code.cycle(data, row)?;
                code.phase(false, data, row)?;
            }
        }
        _ => return Err("wrong operation for this compiled handle".into()),
    }
    for strengths in out.chunks_exact(r.outputs) {
        results.push(
            strengths
                .iter()
                .map(|b| b"0123456789abcdef"[*b as usize] as char)
                .collect::<String>(),
        );
    }
    let elapsed = start.elapsed().as_micros();
    Ok(json!({"strengths":results,"compute_us":elapsed}))
}
pub(super) fn register(reg: &mut OpRegistry) {
    let coords = json!({"type":"array","maxItems":8192,"items":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"integer"}}});
    reg.register(OpSpec{
        name:"sim.compile_settled",domain:"sim",
        summary:"JIT a settled feed-forward circuit from all lever positions and ordered probes. Replaces the previous handle. No tick simulation.",
        tags:&["sim","jit","settled"],mutates:false,long_running:true,
        args_schema:json!({"type":"object","required":["inputs","probes"],"properties":{"inputs":coords,"probes":coords,"simd":{"type":"boolean","default":true}}}),
        ts_sig:"(args: { inputs: P3[]; probes: P3[]; simd?: boolean }): { handle: string; simd: boolean; ops: number; inputs: number; probes: number; code_bytes: number; trace_us: number; jit_us: number }",
        handler:Arc::new(|s,id,args|compile(s,id,args,false)),
    });
    reg.register(OpSpec{
        name:"sim.eval_settled",domain:"sim",
        summary:"Read settled outputs without advancing time. Each row is one bit per lever in input order. Returns one hex digit per probe in probe order.",
        tags:&["sim","jit","settled"],mutates:false,long_running:false,
        args_schema:json!({"type":"object","required":["handle","rows"],"properties":{"handle":{"type":"string"},"rows":{"type":"array","minItems":1,"maxItems":4096,"items":{"type":"string","pattern":"^[01]*$"}}}}),
        ts_sig:"(args: { handle: string; rows: string[] }): { strengths: string[]; compute_us: number }",
        handler:Arc::new(|s,id,args|evaluate(s,id,args,false)),
    });
    reg.register(OpSpec{
        name:"sim.compile_clocked",domain:"sim",
        summary:"Compile a single-clock repeater-lock circuit. Declare the low clock lever separately from data inputs. Replaces the compiled handle.",
        tags:&["sim","jit","clock"],mutates:false,long_running:true,
        args_schema:json!({"type":"object","required":["inputs","clock","probes"],"properties":{"inputs":coords,"clock":coords["items"],"probes":coords}}),
        ts_sig:"(args: { inputs: P3[]; clock: P3; probes: P3[] }): { handle: string; inputs: number; probes: number; storage_elements: number; ops: number; code_bytes: number; compile_us: number }",
        handler:Arc::new(|s,id,args|compile(s,id,args,true)),
    });
    reg.register(OpSpec{
        name:"sim.run_clocked",domain:"sim",
        summary:"Advance private register state by one settled low-high-low cycle per data row. Returns hex strengths after each falling edge. Optional reset restores captured state before the first row.",
        tags:&["sim","jit","clock"],mutates:false,long_running:false,
        args_schema:json!({"type":"object","required":["handle","rows"],"properties":{"handle":{"type":"string"},"rows":{"type":"array","minItems":1,"maxItems":4096,"items":{"type":"string","pattern":"^[01]*$"}},"reset":{"type":"boolean","default":false}}}),
        ts_sig:"(args: { handle: string; rows: string[]; reset?: boolean }): { strengths: string[]; compute_us: number }",
        handler:Arc::new(|s,id,args|evaluate(s,id,args,true)),
    });

    reg.register(OpSpec {
        name: "sim.fast_analyze",
        domain: "sim",
        summary: "Compile (and cache) a static TickGraph for the loaded simulation, returning gate/ROM/chain statistics and optional live clock & active-working-set profiling.",
        tags: &["sim", "jit", "tick_graph", "analyze"],
        mutates: false,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "properties": {
                "actions": coords,
                "sample_ticks": { "type": "integer", "minimum": 0, "maximum": 2000, "default": 0 }
            }
        }),
        ts_sig: "(args?: { actions?: P3[]; sample_ticks?: number }): { compile_ms: number; stats: Record<string, any>; activity?: Record<string, any> }",
        handler: Arc::new(|sessions, ws_id, args| {
            let sample_ticks = args
                .get("sample_ticks")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            sessions.with_ws_mut(ws_id, |ws| {
                if ws.sim_dirty {
                    return Err("load current geometry with sim.load first".into());
                }
                let s = ws.sim.as_mut().ok_or("call sim.load first")?;
                let offset = s.offset;
                let actions = if args.get("actions").is_some() {
                    pins(&args, "actions", offset)?
                } else {
                    Vec::new()
                };
                let t0 = Instant::now();
                if s.tick_graph.is_none() {
                    let tg = mc_tick_jit::TickGraph::compile(&s.sim)
                        .map_err(|e| format!("TickGraph compile failed: {e}"))?;
                    s.tick_graph = Some(tg);
                }
                let compile_ms = t0.elapsed().as_secs_f64() * 1e3;
                let tg = s.tick_graph.as_ref().unwrap();
                let st = tg.stats();
                let mut out = json!({
                    "compile_ms": compile_ms,
                    "stats": {
                        "total_gates": st.total_gates,
                        "active_gates": st.active_gates,
                        "folded_constants": st.folded_constants,
                        "folded_cse": st.folded_cse,
                        "folded_chains": st.folded_chains,
                        "delay_chains": st.delay_chains,
                        "simd_lock_banks": st.simd_lock_banks,
                        "simd_lock_lanes": st.simd_lock_lanes,
                        "edges": st.edges,
                        "repeaters": st.repeaters,
                        "lockable_repeaters": st.lockable_repeaters,
                        "comparators": st.comparators,
                        "container_comparators": st.container_comparators,
                        "torches": st.torches,
                        "lamps": st.lamps,
                        "levers": st.levers,
                        "buttons": st.buttons,
                        "linear_repeater_chains": st.linear_repeater_chains,
                        "linear_chain_repeaters_collapsible": st.linear_chain_repeaters_collapsible,
                        "container_signal_hist": st.container_signal_hist,
                    }
                });
                if sample_ticks > 0 {
                    let act = tg
                        .analyze_activity(&actions, sample_ticks)
                        .map_err(|e| e.to_string())?;
                    out["activity"] = json!({
                        "ticks_analyzed": act.ticks_analyzed,
                        "total_gate_updates": act.total_gate_updates,
                        "unique_gates_toggled": act.unique_gates_toggled,
                        "repeater_updates": act.repeater_updates,
                        "comparator_updates": act.comparator_updates,
                        "torch_updates": act.torch_updates,
                        "lamp_updates": act.lamp_updates,
                        "dominant_clock_period_ticks": act.dominant_clock_period_ticks,
                        "oscillating_gate_count": act.oscillating_gate_count,
                    });
                }
                Ok(out)
            })
        }),
    });

    reg.register(OpSpec {
        name: "sim.fast_optimize",
        domain: "sim",
        summary: "Profile-guided L1 hot-set compaction on the cached TickGraph so active gates sit contiguously in cache for subsequent `sim.step({ fast: true })` runs.",
        tags: &["sim", "jit", "tick_graph", "optimize"],
        mutates: false,
        long_running: true,
        args_schema: json!({
            "type": "object",
            "properties": {
                "actions": coords,
                "warmup_ticks": { "type": "integer", "minimum": 1, "maximum": 2000, "default": 400 }
            }
        }),
        ts_sig: "(args?: { actions?: P3[]; warmup_ticks?: number }): { optimized: boolean; active_gates: number; optimize_ms: number }",
        handler: Arc::new(|sessions, ws_id, args| {
            let warmup = args
                .get("warmup_ticks")
                .and_then(Value::as_u64)
                .unwrap_or(400);
            sessions.with_ws_mut(ws_id, |ws| {
                if ws.sim_dirty {
                    return Err("load current geometry with sim.load first".into());
                }
                let s = ws.sim.as_mut().ok_or("call sim.load first")?;
                let offset = s.offset;
                let actions = if args.get("actions").is_some() {
                    pins(&args, "actions", offset)?
                } else {
                    Vec::new()
                };
                let t0 = Instant::now();
                if s.tick_graph.is_none() {
                    let tg = mc_tick_jit::TickGraph::compile(&s.sim)
                        .map_err(|e| format!("TickGraph compile failed: {e}"))?;
                    s.tick_graph = Some(tg);
                }
                let optimized = s
                    .tick_graph
                    .as_ref()
                    .unwrap()
                    .optimize_hot_layout(&actions, warmup)
                    .map_err(|e| e.to_string())?;
                let active_gates = optimized.node_count();
                s.tick_graph = Some(optimized);
                Ok(json!({
                    "optimized": true,
                    "active_gates": active_gates,
                    "optimize_ms": t0.elapsed().as_secs_f64() * 1e3
                }))
            })
        }),
    });
}
