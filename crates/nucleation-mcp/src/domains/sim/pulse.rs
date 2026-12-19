//! A physical launch with simultaneous internal and external digital probes.
use super::*;
use nucleation_hdl::verify::pulse::{analyze, vcd};
use std::collections::BTreeSet;

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Bus {
    pins: Vec<[i32; 3]>,
    #[serde(default)]
    idle: u64,
    value: u64,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Probe {
    name: String,
    rise: usize,
    #[serde(flatten)]
    bus: Bus,
}
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Pulse {
    drives: Vec<Bus>,
    probes: Vec<Probe>,
    width: usize,
    horizon: usize,
    #[serde(default)]
    warmup: usize,
    #[serde(default)]
    vcd: bool,
}
impl Bus {
    fn validate(&self) -> Result<(), String> {
        let n = self.pins.len();
        if !(1..=64).contains(&n)
            || self.pins.iter().collect::<BTreeSet<_>>().len() != n
            || (n < 64 && (self.idle | self.value) >> n != 0)
        {
            return Err("supply 1..64 distinct pins per bus and values fitting the bus".into());
        }
        Ok(())
    }
    fn set(&self, s: &mut LiveSimState, on: bool) {
        let value = if on { self.value } else { self.idle };
        for (i, &[x, y, z]) in self.pins.iter().enumerate() {
            if s.read_bit(x, y, z) != (value & (1 << i) != 0) {
                let p = s.to_sim_pos(x, y, z);
                s.sim.use_block(p);
            }
        }
    }
}
impl Pulse {
    fn validate(&self, s: &LiveSimState) -> Result<(), String> {
        if self.width == 0
            || self.horizon > 10000
            || self.warmup > 10000 - self.horizon
            || self.drives.is_empty()
            || self.probes.is_empty()
        {
            return Err("need drives, probes, positive width and at most 10000 total ticks".into());
        }
        let mut driven = BTreeSet::new();
        for d in &self.drives {
            d.validate()?;
            for &[x, y, z] in &d.pins {
                if !driven.insert((x, y, z)) || !s.block(x, y, z).starts_with("minecraft:lever[") {
                    return Err(format!("expected unique lever at {x},{y},{z}"));
                }
            }
        }
        let mut names = BTreeSet::new();
        let mut budget = 1_000_000usize;
        for p in &self.probes {
            p.bus.validate()?;
            if p.name.is_empty()
                || !names.insert(&p.name)
                || p.rise > self.horizon
                || self.width > self.horizon - p.rise
            {
                return Err(
                    "use distinct probe names and capture through every falling edge".into(),
                );
            }
            budget = budget
                .checked_sub((self.horizon + 1) * p.bus.pins.len())
                .ok_or("pulse exceeds one million bit samples")?;
            for &[x, y, z] in &p.bus.pins {
                if s.powered(x, y, z).is_none() && s.lit(x, y, z).is_none() && s.power(x, y, z) < 0
                {
                    return Err(format!("no digital signal at {x},{y},{z}"));
                }
            }
        }
        Ok(())
    }
}

pub(super) fn register(reg: &mut OpRegistry) {
    reg.register(OpSpec{
        name:"sim.pulse",domain:"sim",
        summary:"Pulse lever buses together and verify named physical probes at every game tick. Reports skew, missing, split, distorted, shifted and spurious lanes, first error, edge intervals and optional VCD.",
        tags:&["sim","pulse","timing","test"],
        mutates:false,long_running:true,
        args_schema:json!(schemars::schema_for!(Pulse)),
        ts_sig:"(args:{drives:{pins:P3[];value:number;idle?:number}[];probes:{name:string;pins:P3[];value:number;idle?:number;rise:number}[];width:number;horizon:number;warmup?:number;vcd?:boolean})=>{tick:number;passed:boolean;probes:any[]}",
        handler:Arc::new(|sessions,ws_id,args|{
            let a:Pulse=serde_json::from_value(args.clone()).map_err(|e|e.to_string())?;
            let (rev,tick,watches,blocks,delta,captures)=sessions.with_ws_mut(ws_id,|ws|{
                let s=ws.sim.as_mut().ok_or("call sim.load before sim.pulse")?;
                a.validate(s)?;
                let mut captures=vec![Vec::with_capacity(a.horizon+1);a.probes.len()];
                for d in &a.drives{d.set(s,false)}
                s.sim.run(a.warmup as u64);
                for t in 0..=a.horizon{
                    if t>0{s.sim.run(1);}
                    if t==0||t==a.width{for d in &a.drives{d.set(s,t==0)}}
                    for (v,p) in captures.iter_mut().zip(&a.probes){v.push(s.read_bus(&p.bus.pins).0)}
                }
                s.tick+=(a.warmup+a.horizon) as u64;
                let cells=s.snapshot_cells();
                let delta=compute_cell_delta(&s.last_cells,&cells,INLINE_PATCH_LIMIT);
                s.last_cells=cells;
                let watches=s.sample_watches();
                if !watches.is_empty(){
                    if s.wave.len()>=1024{s.wave.remove(0);}
                    s.wave.push(json!({"tick":s.tick,"watches":watches}));
                }
                Ok((ws.revision,s.tick,watches,s.last_cells.len(),delta,captures))
            })?;
            sessions.emit(WorkspaceEvent::SimStepped{id:ws_id.into(),tick,watches,changed_blocks:delta.changed_blocks,dirty_chunks:delta.dirty_chunks.clone()});
            if delta.changed_blocks>0{
                sessions.emit(WorkspaceEvent::BlocksDelta{id:ws_id.into(),rev,op:"sim.pulse".into(),source:"sim".into(),blocks,changed_blocks:delta.changed_blocks,dirty_chunks:delta.dirty_chunks,truncated:delta.truncated,set_blocks:delta.set_blocks});
            }
            let mut passed=true;
            let mut probes=vec![];
            for (p,v) in a.probes.iter().zip(captures){
                let pins=p.bus.pins.iter().map(|&[x,y,z]|(x,y,z)).collect::<Vec<_>>();
                let r=analyze(&pins,&v,p.bus.idle,p.bus.value,p.rise,a.width)?;
                passed&=r.passed();
                let edges=r.lanes.iter().map(|l|json!({"pin":l.point,"pulses":l.pulses.iter().map(|e|(e.rise,e.fall)).collect::<Vec<_>>()})).collect::<Vec<_>>();
                let mut out=json!({"name":p.name,"passed":r.passed(),"window":r.window,"skew":r.skew(),"first_error":r.first_error,"missing":r.missing,"unexpected":r.unexpected,"split":r.split,"distorted":r.distorted,"open":r.open,"shifted":r.shifted,"lanes":edges});
                if a.vcd{out["vcd"]=json!(vcd(&pins,&v)?);}
                probes.push(out);
            }
            Ok(json!({"tick":tick,"passed":passed,"probes":probes}))
        })
    });
}
