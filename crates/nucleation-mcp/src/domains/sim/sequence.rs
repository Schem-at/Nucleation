//! A short, prevalidated physical test sequence with one display update.
//! Reads at each requested edge are taken from the live simulation.
use super::*;

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Sequence {
    steps: Vec<Step>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Step {
    #[serde(default)]
    pins: Vec<[i32; 3]>,
    value: Option<u64>,
    ticks: u64,
    #[serde(default)]
    sample: Vec<[i32; 3]>,
    expect: Option<u64>,
    stop_if: Option<u64>,
}

fn validate(seq: &Sequence) -> Result<(), String> {
    if !(1..=256).contains(&seq.steps.len()) {
        return Err("expected 1..256 steps".into());
    }
    let mut remaining = 10_000u64;
    for (i, step) in seq.steps.iter().enumerate() {
        remaining = remaining
            .checked_sub(step.ticks)
            .ok_or("sequence exceeds 10000 game ticks")?;
        let fits = |v: u64, n: usize| n == 64 || (n < 64 && v < (1u64 << n));
        if step.pins.is_empty() != step.value.is_none()
            || step.value.is_some_and(|v| !fits(v, step.pins.len()))
            || step
                .pins
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != step.pins.len()
        {
            return Err(format!(
                "step {i}: supply unique drive pins and a value fitting 1..64 bits"
            ));
        }
        if step.sample.len() > 64
            || [step.expect, step.stop_if]
                .into_iter()
                .flatten()
                .any(|v| step.sample.is_empty() || !fits(v, step.sample.len()))
        {
            return Err(format!("step {i}: invalid sample width or comparison"));
        }
    }
    Ok(())
}

pub(super) fn register(reg: &mut OpRegistry) {
    reg.register(OpSpec {
        name: "sim.sequence",
        domain: "sim",
        summary: "Drive levers, tick, then sample at each step. Stops on expect mismatch or stop_if equality. One final viewport delta. Max 256 steps and 10000 total ticks.",
        tags: &["sim","sequence","clock","test"],
        mutates: false,
        long_running: true,
        args_schema: json!(schemars::schema_for!(Sequence)),
        ts_sig: "(args: { steps: { pins?: P3[]; value?: number; ticks: number; sample?: P3[]; expect?: number; stop_if?: number }[] }): { tick:number; passed:boolean; samples:{step:number; tick:number; value:number}[]; completed:number }",
        handler: Arc::new(|sessions,ws_id,args| {
            let seq:Sequence=serde_json::from_value(args.clone()).map_err(|e|e.to_string())?;
            validate(&seq)?;
            let (rev,tick,samples,completed,failure,watches,blocks,delta) = sessions.with_ws_mut(ws_id,|ws| {
                let s=ws.sim.as_mut().ok_or("call sim.load before sim.sequence")?;
                for step in &seq.steps {
                    for &[x,y,z] in &step.pins {
                        if !s.block(x,y,z).starts_with("minecraft:lever[") {
                            return Err(format!("drive pin {x},{y},{z} is not a lever"));
                        }
                    }
                }
                let mut samples=Vec::new();
                let mut failure=None;
                let mut completed=0;
                for (i,step) in seq.steps.iter().enumerate() {
                    if let Some(value)=step.value {
                        for (bit,&[x,y,z]) in step.pins.iter().enumerate() {
                            if s.read_bit(x,y,z) != (value & (1<<bit)!=0) {
                                let p=s.to_sim_pos(x,y,z);
                                s.sim.use_block(p);
                            }
                        }
                    }
                    s.sim.run(step.ticks);
                    s.tick+=step.ticks;
                    completed+=1;
                    if !step.sample.is_empty() {
                        let value=s.read_bus(&step.sample).0;
                        samples.push(json!({"step":i,"tick":s.tick,"value":value}));
                        if step.expect.is_some_and(|v|v!=value) {
                            failure=Some(json!({"step":i,"expected":step.expect,"actual":value}));
                            break;
                        }
                        if step.stop_if == Some(value) {break;}
                    }
                }
                let cells=s.snapshot_cells();
                let delta=compute_cell_delta(&s.last_cells,&cells,INLINE_PATCH_LIMIT);
                s.last_cells=cells;
                let watches=s.sample_watches();
                if !watches.is_empty() {
                    if s.wave.len()>=1024 {s.wave.remove(0);}
                    s.wave.push(json!({"tick":s.tick,"watches":watches}));
                }
                Ok((ws.revision,s.tick,samples,completed,failure,watches,s.last_cells.len(),delta))
            })?;
            sessions.emit(WorkspaceEvent::SimStepped {
                id:ws_id.into(),tick,watches,
                changed_blocks:delta.changed_blocks,dirty_chunks:delta.dirty_chunks.clone(),
            });
            if delta.changed_blocks>0 {
                sessions.emit(WorkspaceEvent::BlocksDelta {
                    id:ws_id.into(),rev,op:"sim.sequence".into(),source:"sim".into(),blocks,
                    changed_blocks:delta.changed_blocks,dirty_chunks:delta.dirty_chunks,
                    truncated:delta.truncated,set_blocks:delta.set_blocks,
                });
            }
            Ok(json!({"tick":tick,"samples":samples,"completed":completed,"passed":failure.is_none(),"failure":failure}))
        }),
    });
}
