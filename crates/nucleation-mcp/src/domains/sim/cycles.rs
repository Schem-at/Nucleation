//! Repeated interactions on an isolated copy. No long-held workspace lock.
use super::*;
use nucleation::tick::{from_schematic_with_volume_limit, Pos, StopReason, TickSettleMode};

pub(super) fn register(reg: &mut OpRegistry) {
    reg.register(OpSpec {
        name:"sim.test_cycles", domain:"sim",
        summary:"Repeat clicks on a fresh in-world copy of the saved schematic. Return block states at each boundary plus exact transition reuse counters. The live workspace is unchanged.",
        tags:&["sim","mc-tick","performance","piston"],mutates:false,long_running:true,
        args_schema:json!({
            "type":"object","required":["pos","intervals","cycles","probes"],
            "properties":{
                "pos":{"type":"array","items":{"type":"integer"},"minItems":3,"maxItems":3},
                "probes":{"type":"array","items":{"type":"array","items":{"type":"integer"},"minItems":3,"maxItems":3},"minItems":1,"maxItems":64},
                "intervals":{"type":"array","items":{"type":"integer","minimum":1},"minItems":1,"maxItems":64},
                "cycles":{"type":"integer","minimum":1,"maximum":10000},
                "warmup":{"type":"integer","minimum":0,"maximum":10000,"default":10},
                "reuse":{"type":"boolean","default":true}
            }
        }),
        ts_sig:"(args: { pos: P3; probes: P3[]; intervals: number[]; cycles: number; warmup?: number; reuse?: boolean }): { samples: string[][]; ticks: number; hits: number; misses: number; bypasses: number; reused_ticks: number; elapsed_us: number }",
        handler:Arc::new(test_cycles),
    });
}

fn test_cycles(sessions: &SessionManager, id: &str, args: &Value) -> Result<Value, String> {
    let pos = parse_p3(&args["pos"], "pos")?;
    let probes = parse_p3_list(&args["probes"], "probes")?;
    let intervals: Vec<u64> =
        serde_json::from_value(args["intervals"].clone()).map_err(|_| "invalid intervals")?;
    let cycles = args["cycles"].as_u64().ok_or("expected cycles")?;
    let warmup = args
        .get("warmup")
        .map_or(Ok(10), |v| v.as_u64().ok_or("expected warmup"))?;
    let reuse = args
        .get("reuse")
        .map_or(Ok(true), |v| v.as_bool().ok_or("expected boolean reuse"))?;
    if !(1..=10000).contains(&cycles)
        || warmup > 10000
        || !(1..=64).contains(&probes.len())
        || !(1..=64).contains(&intervals.len())
        || intervals.iter().any(|x| !(1..=1_000_000).contains(x))
        || intervals.iter().sum::<u64>() * cycles > 1_000_000
        || intervals.len() * cycles as usize * probes.len() > 32768
    {
        return Err("limit of one million ticks and 32768 sampled states per test".into());
    }
    let schematic = sessions.with_ws(id, |ws| {
        if !matches!(ws.kind, crate::session::WorkspaceKind::Schematic) || ws.block_count() == 0 {
            return Err("load a schematic first".into());
        }
        Ok(ws.schematic.clone())
    })?;
    let lo = schematic.get_bounding_box().min;
    let origin = schematic.simulation_origin().unwrap_or(lo);
    let mut s = from_schematic_with_volume_limit(
        &schematic,
        TickSettleMode::InWorld,
        Pos::new(origin.0, origin.1, origin.2),
        &[],
        4_000_000,
    )
    .map_err(|e| e.to_string())?;
    let local = |(x, y, z): (i32, i32, i32)| -> Result<Pos, String> {
        let sub = |a: i32, b| a.checked_sub(b).ok_or("coordinate overflow");
        let p = Pos::new(sub(x, lo.0)?, sub(y, lo.1)?, sub(z, lo.2)?);
        if !s.world().bounds().contains(p) {
            return Err("pin outside simulation".into());
        }
        Ok(p)
    };
    let input = local(pos)?;
    let pins = probes
        .into_iter()
        .map(local)
        .collect::<Result<Vec<_>, _>>()?;
    s.discard_recording();
    if s.run(warmup) != StopReason::Completed {
        return Err("warmup stopped".into());
    }
    let mut samples = Vec::new();
    let mut runner = s.transitions();
    let start = std::time::Instant::now();
    for _ in 0..cycles {
        for &dt in &intervals {
            let result = if reuse {
                runner.advance(Some(input), dt)
            } else {
                let sim = runner.simulation_mut();
                sim.use_block(input);
                sim.run(dt)
            };
            let sim = runner.simulation();
            if result != StopReason::Completed {
                return Err(format!(
                    "stopped at {}: {result:?} {:?}",
                    sim.tick_count(),
                    sim.refusal()
                ));
            }
            let states = pins
                .iter()
                .map(|p| {
                    sim.registry()
                        .descriptor(sim.world().get(*p))
                        .unwrap_or("minecraft:air")
                        .to_owned()
                })
                .collect::<Vec<_>>();
            samples.push(states);
        }
    }
    let elapsed = start.elapsed();
    let stats = runner.stats();
    Ok(
        json!({"samples":samples,"ticks":runner.simulation().tick_count()-warmup,"hits":stats.hits,"misses":stats.misses,"bypasses":stats.bypasses,"reused_ticks":stats.reused_ticks,"elapsed_us":elapsed.as_micros()}),
    )
}
