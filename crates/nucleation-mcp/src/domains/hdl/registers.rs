//! Measure the physical capture window of a side-locked register on a private board.
use super::*;
use nucleation_hdl::verify::{simulate, Sim};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Probe {
    /// A rising-edge clock lever, initially off.
    clock: Point,
    /// Input levers, least significant bit first.
    data: Vec<Point>,
    /// Side-locked storage repeaters in bit order.
    storage: Vec<Point>,
    /// Output probes, dust or a powered component.
    q: Vec<Point>,
    /// Optional digital probes immediately before each storage repeater.
    receivers: Option<Vec<Point>>,
    period_gt: u32,
    high_gt: u32,
    /// Toggle data this long after each rising edge. Setup = period - hold.
    hold_gt: u32,
    max_skew_gt: Option<u32>,
}

fn bit(sim: &Sim, (x, y, z): Point) -> bool {
    sim.powered(x, y, z).unwrap_or_else(|| sim.on(x, y, z))
}

fn locked(sim: &Sim, (x, y, z): Point) -> bool {
    sim.block(x, y, z).contains("locked=true")
}

fn measure(build: &Build, p: Probe) -> Result<Value, String> {
    let n = p.data.len();
    if !(1..=64).contains(&n)
        || p.storage.len() != n
        || p.q.len() != n
        || p.receivers.as_ref().is_some_and(|v| v.len() != n)
    {
        return Err(
            "data, storage, q and optional receivers must have equal widths of 1..64 bits".into(),
        );
    }
    if !(2..=4096).contains(&p.period_gt)
        || !(1..p.period_gt).contains(&p.high_gt)
        || !(1..p.period_gt).contains(&p.hold_gt)
    {
        return Err(
            "period_gt must be 2..4096 and both high_gt and hold_gt must be inside the period"
                .into(),
        );
    }
    let state = |point: &Point| build.cells.get(point).map(String::as_str).unwrap_or("");
    for pins in [&p.storage, &p.q, &p.data]
        .into_iter()
        .chain(p.receivers.iter())
    {
        if pins.iter().collect::<BTreeSet<_>>().len() != n {
            return Err("duplicate register probe within bus".into());
        }
    }
    for point in p.data.iter().chain([&p.clock]) {
        if !state(point).starts_with("minecraft:lever[") || !state(point).contains("powered=false")
        {
            return Err(format!("expected off lever at {point:?}"));
        }
    }
    if p.data.contains(&p.clock) {
        return Err("clock and data levers must be distinct".into());
    }
    for point in &p.storage {
        if !state(point).starts_with("minecraft:repeater[") {
            return Err(format!("expected storage repeater at {point:?}"));
        }
    }
    for point in p.q.iter().chain(p.receivers.iter().flatten()) {
        if !state(point).starts_with("minecraft:redstone_wire[")
            && !state(point).contains("powered=")
        {
            return Err(format!("expected dust or powered probe at {point:?}"));
        }
    }
    let mut sim = simulate(build, 4096)?;
    sim.sim.discard_recording();
    if !sim.sim.is_quiescent()
        || p.storage.iter().any(|&pos| !locked(&sim, pos))
        || p.q.iter().any(|&pos| bit(&sim, pos))
    {
        return Err("expected a settled, initially locked and cleared register".into());
    }
    let period = p.period_gt as i32;
    let setup = period - p.hold_gt as i32;
    let mut arrivals = vec![None; n];
    let mut windows = Vec::new();
    let mut failures = Vec::new();
    let mut max_skew = 0;
    let mut data_events = vec![Vec::new(); n];
    let mut q_events = vec![Vec::new(); n];
    let mut lock_events = vec![Vec::new(); n];
    let mut prev_q = vec![false; n];
    let mut prev_lock = vec![true; n];
    let mut prev_d = vec![false; n];
    // Drive the next word before its edge, without settling between cycles.
    for tick in -setup..=2 * period {
        if tick > -setup {
            sim.run_gt(1);
        }
        if tick == -setup || tick == p.hold_gt as i32 || tick == period + p.hold_gt as i32 {
            for &(x, y, z) in &p.data {
                sim.use_block(x, y, z);
            }
        }
        if tick >= 0
            && tick < 2 * period
            && (tick % period == 0 || tick % period == p.high_gt as i32)
        {
            sim.use_block(p.clock.0, p.clock.1, p.clock.2);
        }
        for i in 0..n {
            let q = bit(&sim, p.q[i]);
            let l = locked(&sim, p.storage[i]);
            if q != prev_q[i] {
                q_events[i].push(tick);
                prev_q[i] = q;
            }
            if l != prev_lock[i] {
                lock_events[i].push(tick);
                prev_lock[i] = l;
            }
            if let Some(r) = &p.receivers {
                let d = bit(&sim, r[i]);
                if d != prev_d[i] {
                    data_events[i].push(tick);
                    prev_d[i] = d;
                }
            }
        }
    }
    if let Some(e) = sim.sim.refusal() {
        return Err(format!("simulation refused: {e:?}"));
    }
    for cycle in 0..2 {
        let start = cycle * period;
        let mut open = vec![None; n];
        let mut close = vec![None; n];
        let mut margins = vec![None; n];
        arrivals.fill(None);
        for i in 0..n {
            let within = |times: &[i32]| {
                times
                    .iter()
                    .copied()
                    .filter(|&t| t >= start && t < start + period)
                    .map(|t| t - start)
                    .collect::<Vec<_>>()
            };
            let locks = within(&lock_events[i]);
            let edges = within(&q_events[i]);
            if let [lo, hi] = locks.as_slice() {
                open[i] = Some(*lo);
                close[i] = Some(*hi);
                if p.receivers.is_some() {
                    let events = &data_events[i];
                    let before = events.iter().filter(|&&t| t < start + lo).count();
                    if before % 2 != (cycle == 0) as usize
                        || before == 0
                        || events.get(before).is_none_or(|&t| t <= start + hi)
                    {
                        failures.push(format!(
                            "cycle {cycle} bit {i}: receiver unstable or wrong during unlock"
                        ));
                    } else {
                        margins[i] =
                            Some([start + lo - events[before - 1], events[before] - start - hi]);
                    }
                }
            } else {
                failures.push(format!(
                    "cycle {cycle} bit {i}: expected one unlock and relock, got {locks:?}"
                ));
            }
            if let [at] = edges.as_slice() {
                arrivals[i] = Some(*at);
                if open[i].is_some_and(|o| *at < o) {
                    failures.push(format!("cycle {cycle} bit {i}: Q changed before unlock"));
                }
            } else {
                failures.push(format!(
                    "cycle {cycle} bit {i}: expected one Q transition, got {edges:?}"
                ));
            }
            if cycle == 0
                && (q_events[i].len() != 2
                    || lock_events[i].len() != 4
                    || !prev_lock[i]
                    || prev_q[i])
            {
                failures.push(format!(
                    "bit {i}: extra or missing edge, or incorrect final state"
                ));
            }
        }
        let spread = |times: &[Option<i32>]| -> Option<u32> {
            if times.contains(&None) {
                return None;
            }
            Some((times.iter().flatten().max()? - times.iter().flatten().min()?) as u32)
        };
        let skews = [spread(&open), spread(&arrivals), spread(&close)];
        max_skew = max_skew.max(skews.iter().flatten().copied().max().unwrap_or(0));
        windows.push(json!({"edge":if cycle==0{"rising_data"}else{"falling_data"},"unlock_gt":open,"q_gt":arrivals,"relock_gt":close,"unlock_skew_gt":skews[0],"q_skew_gt":skews[1],"relock_skew_gt":skews[2],"receiver_margins_gt":margins}));
    }
    if p.max_skew_gt.is_some_and(|limit| max_skew > limit) {
        failures.push(format!("measured skew {max_skew} gt exceeds budget"));
    }
    Ok(
        json!({"pass":failures.is_empty(),"failures":failures,"max_skew_gt":max_skew,"setup_gt":setup,"hold_gt":p.hold_gt,"period_gt":period,"cycles":windows}),
    )
}

pub(super) fn register(reg: &mut OpRegistry) {
    reg.register(OpSpec{
        name:"hdl.measure_register",domain:"hdl",mutates:false,long_running:true,
        summary:"Probe two consecutive captures on a private mc-tick board. Measure unlock, Q, relock, skew and optional receiver timing margins per bit.",
        tags:&["register","timing","clock","skew","hold","setup"],
        args_schema:json!(schemars::schema_for!(Probe)),
        ts_sig:"(args:{clock:P3;data:P3[];storage:P3[];q:P3[];receivers?:P3[];period_gt:number;high_gt:number;hold_gt:number;max_skew_gt?:number}): {pass:boolean;failures:string[];max_skew_gt:number;cycles:any[];setup_gt:number;hold_gt:number;period_gt:number}",
        handler:Arc::new(|s,id,a|{
            let p=serde_json::from_value(a.clone()).map_err(|e|e.to_string())?;
            let build=s.with_ws(id,|ws|Ok(ws.hdl.as_ref().ok_or("use an HDL workspace")?.router.tile.build.clone()))?;
            measure(&build,p)
        })
    });
}
