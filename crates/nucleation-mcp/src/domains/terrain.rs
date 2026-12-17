//! Terrain and construction operations use inclusive, signed block coordinates.
use super::{box3, op, OpRegistry, SessionManager};
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn register(r: &mut OpRegistry) {
    r.register_domain(
        "terrain",
        "Surface queries, foundations and spline tunnels.",
    );
    r.register_domain("spatial", "Collision and clearance checks.");
    for (name, summary, fields, edit) in [
        ("terrain.sample", "Surface height, material, unit normal and slope in degrees at x,z.", "x:integer z:integer", false),
        ("terrain.heightmap", "Highest occupied cell per column in an inclusive box, in z-major order.", "min:p max:p step?:integer", false),
        (
            "terrain.conform",
            "Fill foundations above terrain up to target_y or terrace the surface in multiples of step.",
            "min:p max:p target_y?:integer step?:integer block?:string",
            true,
        ),
        ("terrain.carve_spline", "Excavate a round tunnel along a Catmull-Rom spline.", "points:array radius:number", true),
        (
            "building.extrude_path",
            "Sweep a round brush over spline, polyline or bezier controls. Supply matching slab/stair IDs for smoothing.",
            "points:array radius:number shape?:string palette?:palette block?:string brush?:object hollow?:number mode?:string",
            true,
        ),
        (
            "building.scatter",
            "Place a deterministic scatter above sampled terrain. Density is 0..1.",
            "min:p max:p density?:number seed?:integer block?:string",
            true,
        ),
        (
            "building.facade",
            "Fill one vertical wall with repeating windows, mullions and floor bands.",
            "min:p max:p block?:string window?:string bay?:integer floor_height?:integer",
            true,
        ),
        ("spatial.clearance", "Check a proposed volume and return up to limit obstructions.", "min:p max:p limit?:integer", false),
    ] {
        op(r, name, summary, edit, fields, run);
    }
}
fn run(s: &SessionManager, id: &str, a: &Value, name: &str) -> Result<Value, String> {
    if matches!(name, "terrain.carve_spline" | "building.extrude_path") {
        if !a["radius"].is_number() {
            return Err("missing radius".into());
        }
        return super::curves::draw(s, id, a, name == "terrain.carve_spline");
    }
    let int = |k: &str| -> Result<i32, String> {
        serde_json::from_value(a[k].clone()).map_err(|_| format!("expected integer {k}"))
    };
    let sample = name == "terrain.sample";
    let (lo, hi) = if sample {
        let (x, z) = (int("x")?, int("z")?);
        if x.unsigned_abs() > 30_000_000 || z.unsigned_abs() > 30_000_000 {
            return Err("coordinate out of range".into());
        }
        ([x - 1, i32::MIN, z - 1], [x + 1, i32::MAX, z + 1])
    } else {
        box3(a)?
    };
    let [x0, y0, z0] = lo;
    let [x1, y1, z1] = hi;
    if name == "spatial.clearance" {
        return s.with_ws(id, |w| {
            let mut hits = vec![];
            let mut total = 0;
            let limit = a["limit"].as_u64().unwrap_or(16).min(4096) as usize;
            w.visit_box(lo.into(), hi.into(), |p, b| {
                if hits.len() < limit {
                    hits.push(json!({"pos":p,"state":b}));
                }
                total += 1;
            });
            Ok(json!({"clear":total==0,"count":total,"hits":hits}))
        });
    }
    let step = int("step").unwrap_or(1);
    if step <= 0 || step > 65536 || (x1 - x0 + 1) as i64 * (z1 - z0 + 1) as i64 > 1_048_576 {
        return Err("invalid step or area exceeds 1048576 columns".into());
    }
    let block = a["block"]
        .as_str()
        .unwrap_or(if name == "building.scatter" {
            "minecraft:short_grass"
        } else {
            "minecraft:stone_bricks"
        });
    if name == "building.facade" {
        let bay = int("bay").unwrap_or(4);
        let floor = int("floor_height").unwrap_or(5);
        if (x0 != x1 && z0 != z1)
            || bay < 2
            || floor < 2
            || (x1 - x0 + z1 - z0 + 1) as i64 * (y1 - y0 + 1) as i64 > 2_000_000
        {
            return Err("expected a vertical wall, bay and floor_height >= 2, <=2M blocks".into());
        }
        let glass = a["window"].as_str().unwrap_or("minecraft:glass");
        return s.with_ws_mut(id, |w| {
            let mut n = 0;
            for x in x0..=x1 {
                for z in z0..=z1 {
                    for y in y0..=y1 {
                        let frame = (x - x0 + z - z0) % bay == 0
                            || (y - y0) % floor == 0
                            || y == y1
                            || (x == x1 && z == z1);
                        w.put((x, y, z), if frame { block } else { glass })?;
                        n += 1;
                    }
                }
            }
            Ok(json!({"placed":n}))
        });
    }
    let mut heights = HashMap::new();
    s.with_ws(id, |w| {
        w.visit_box(lo.into(), hi.into(), |(x, y, z), state| {
            let e = heights.entry((x, z)).or_insert((i32::MIN, String::new()));
            if y >= e.0 {
                *e = (y, state)
            }
        });
        Ok(())
    })?;
    if sample {
        let (x, z) = (x0 + 1, z0 + 1);
        let Some((y, m)) = heights.get(&(x, z)) else {
            return Ok(json!({"height":null,"material":null,"normal":null,"slope":null}));
        };
        let h = |x, z| heights.get(&(x, z)).map(|p| p.0).unwrap_or(*y) as f64;
        let (u, v) = (
            (h(x - 1, z) - h(x + 1, z)) * 0.5,
            (h(x, z - 1) - h(x, z + 1)) * 0.5,
        );
        let n = (1. + u * u + v * v).sqrt();
        return Ok(
            json!({"height":y,"material":m,"normal":[u/n,1./n,v/n],"slope":(1./n).acos().to_degrees()}),
        );
    }
    if name == "terrain.heightmap" {
        let rows: Vec<_> = (z0..=z1)
            .step_by(step as usize)
            .map(|z| {
                (x0..=x1)
                    .step_by(step as usize)
                    .map(|x| heights.get(&(x, z)).map(|p| p.0))
                    .collect::<Vec<_>>()
            })
            .collect();
        return Ok(json!({"heights":rows,"step":step,"origin":[x0,z0]}));
    }
    let density = a["density"].as_f64().unwrap_or(0.2);
    if !(0.0..=1.).contains(&density) {
        return Err("density must be 0..1".into());
    }
    let mut seed = a["seed"].as_u64().unwrap_or(42);
    let target = a.get("target_y").map(|_| int("target_y")).transpose()?;
    if target.is_some_and(|y| y < y0 || y > y1) {
        return Err("target_y must be inside the box".into());
    }
    s.with_ws_mut(id, |w| {
        let mut n = 0;
        for z in z0..=z1 {
            for x in x0..=x1 {
                let Some(&(y, _)) = heights.get(&(x, z)) else {
                    continue;
                };
                let top = if name == "building.scatter" {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    if ((seed >> 32) as f64) / 4294967296. >= density {
                        continue;
                    }
                    (y + 1).min(y1)
                } else {
                    target.unwrap_or((y0 + ((y - y0) / step + 1) * step).min(y1))
                };
                for yy in y + 1..=top {
                    if n >= 2_000_000 {
                        return Err("foundation exceeds 2M blocks".into());
                    }
                    w.put((x, yy, z), block)?;
                    n += 1;
                }
            }
        }
        Ok(json!({"placed":n}))
    })
}
