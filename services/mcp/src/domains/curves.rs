//! Block-centred implicit shapes. Bin segments locally so long diagonal paths
//! don't have to rasterize the entire box between their endpoints.
use crate::session::SessionManager;
use nucleation::building::{
    contour::{self, Fit},
    palette_by_name, Brush, Revolve, Shape,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

type V = [f64; 3];
fn vec3(v: &Value) -> Result<V, String> {
    let p: V = serde_json::from_value(v.clone()).map_err(|_| "expected [x,y,z] numbers")?;
    if p.iter().any(|x| x.abs() > 1_000_000.) {
        return Err("coordinate out of range".into());
    }
    Ok(p)
}
fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
fn add(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] + b[i])
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: V) -> f64 {
    dot(a, a).sqrt()
}
fn lerp(a: V, b: V, t: f64) -> V {
    add(a, sub(b, a).map(|n| n * t))
}
fn distance(p: V, (a, b): (V, V)) -> f64 {
    let d = sub(b, a);
    norm(sub(
        p,
        lerp(
            a,
            b,
            (dot(sub(p, a), d) / dot(d, d).max(1e-16)).clamp(0., 1.),
        ),
    ))
}
fn path(a: &Value, kind: &str) -> Result<Vec<V>, String> {
    let pts = if matches!(kind, "line" | "diagonal") {
        vec![vec3(&a["start"])?, vec3(&a["end"])?]
    } else {
        a["points"]
            .as_array()
            .ok_or("missing points")?
            .iter()
            .map(vec3)
            .collect::<Result<Vec<_>, _>>()?
    };
    let n = pts.len();
    if !(2..=4096).contains(&n) || (kind == "bezier" && n > 32) {
        return Err("expected 2..4096 control points (max 32 for bezier)".into());
    }
    let len = pts.windows(2).map(|p| norm(sub(p[1], p[0]))).sum::<f64>();
    if len > 65536. {
        return Err("path too long".into());
    }
    let mut out = vec![pts[0]];
    if kind == "bezier" {
        let count = (len * 2.).ceil().max(1.) as usize;
        for j in 1..=count {
            let mut p = pts.clone();
            for k in (1..n).rev() {
                for i in 0..k {
                    p[i] = lerp(p[i], p[i + 1], j as f64 / count as f64)
                }
            }
            out.push(p[0]);
        }
    } else {
        for i in 0..n - 1 {
            let controls = [
                pts[i.saturating_sub(1)],
                pts[i],
                pts[i + 1],
                pts[(i + 2).min(n - 1)],
            ];
            let steps = if kind == "spline" {
                (controls
                    .windows(2)
                    .map(|p| norm(sub(p[1], p[0])))
                    .fold(0., f64::max)
                    .ceil() as usize)
                    .max(4)
            } else {
                ((norm(sub(pts[i], pts[i + 1])) / 4.).ceil() as usize).max(1)
            };
            for j in 1..=steps {
                let t = j as f64 / steps as f64;
                out.push(if kind == "spline" {
                    contour::catmull_rom(controls, t)
                } else {
                    lerp(pts[i], pts[i + 1], t)
                });
            }
        }
    }
    Ok(out)
}
fn bare(s: &str) -> &str {
    s.split('[')
        .next()
        .unwrap()
        .trim_start_matches("minecraft:")
}
pub(super) fn draw(
    s: &SessionManager,
    id: &str,
    args: &Value,
    carve: bool,
) -> Result<Value, String> {
    let kind = args["shape"].as_str().unwrap_or("spline");
    let sphere = matches!(kind, "sphere" | "ellipsoid");
    let revolution = if kind == "revolve" {
        let stations = args["profile"]
            .as_array()
            .ok_or("revolve requires profile [[height,radius], ...]")?;
        if !(2..=256).contains(&stations.len()) {
            return Err("revolve requires 2..256 profile stations".into());
        }
        let profile: Vec<[f64; 2]> = serde_json::from_value(args["profile"].clone())
            .map_err(|_| "profile must contain [height,radius] number pairs")?;
        if profile
            .iter()
            .any(|[h, r]| h.abs() > 1_000_000. || *r > 1024.)
        {
            return Err("profile height or radius out of range".into());
        }
        let origin = args.get("center").map(vec3).transpose()?.unwrap_or([0.; 3]);
        let axis = args
            .get("axis")
            .map(vec3)
            .transpose()?
            .unwrap_or([0., 1., 0.]);
        let shape = Revolve::new(origin, axis, profile)?;
        let (x, y, z, u, v, w) = shape.bounds();
        nucleation::sdf::checked_sample_volume([x, y, z], [u, v, w])?;
        if args
            .get("hollow")
            .is_some_and(|h| !h.as_f64().is_some_and(|n| n >= 0.))
        {
            return Err("revolve hollow thickness must be a nonnegative number".into());
        }
        Some(shape)
    } else {
        None
    };
    let is_path = !sphere && revolution.is_none();
    if is_path && !matches!(kind, "diagonal" | "line" | "spline" | "bezier" | "polyline") {
        return Err(
            "smooth supports revolve, sphere, ellipsoid, line, diagonal, spline, polyline and bezier".into(),
        );
    }
    let radius = args["radius"]
        .as_f64()
        .unwrap_or_else(|| args["thickness"].as_f64().unwrap_or(1.) / 2.);
    let radii = if kind == "ellipsoid" {
        vec3(&args["radii"])?
    } else {
        [radius; 3]
    };
    if (kind == "sphere" && !args["radius"].is_number())
        || radii.iter().any(|&r| r <= 0. || r > 1024.)
    {
        return Err("supply a radius in (0,1024]".into());
    }
    let center = if sphere && args["center"].is_array() {
        vec3(&args["center"])?
    } else {
        [0.; 3]
    };
    // Use the existing tile walker with the exact revolved AABB. Only
    // actual paths need a swept radius or a guaranteed centreline.
    let (pts, radii) = if let Some(shape) = &revolution {
        let (x, y, z, u, v, w) = shape.bounds();
        (
            vec![[x, y, z].map(f64::from), [u, v, w].map(f64::from)],
            [0.; 3],
        )
    } else if sphere {
        (vec![center, center], radii)
    } else {
        (path(args, kind)?, radii)
    };
    let shell = args["hollow"].as_f64().unwrap_or(0.);
    // Keep thin paths connected even at sub-block radii and 3-axis diagonals.
    let mut spine = HashSet::new();
    if is_path && radius < 0.87 && shell == 0. {
        for pair in pts.windows(2) {
            let count = (norm(sub(pair[1], pair[0])) * 4.).ceil().max(1.) as usize;
            for i in 0..=count {
                spine.insert(
                    lerp(pair[0], pair[1], i as f64 / count as f64).map(|v| v.round() as i32),
                );
            }
        }
    }
    let mut bins: BTreeMap<[i32; 3], Vec<(V, V)>> = BTreeMap::new();
    let mut work = 0i64;
    for pair in pts.windows(2) {
        let bounds = |i: usize| {
            ((pair[0][i].min(pair[1][i]) - radii[i] - 0.9) / 4.).floor() as i32
                ..=((pair[0][i].max(pair[1][i]) + radii[i] + 0.9) / 4.).floor() as i32
        };
        work += bounds(0).count() as i64 * bounds(1).count() as i64 * bounds(2).count() as i64;
        if work > 2_000_000 {
            return Err("curve too large, split the path or reduce radius".into());
        }
        for x in bounds(0) {
            for y in bounds(1) {
                for z in bounds(2) {
                    bins.entry([x, y, z]).or_default().push((pair[0], pair[1]));
                }
            }
        }
    }
    let mut a = args.clone();
    let palette = if a["palette"].is_null() {
        &a["brush"]["palette"]
    } else {
        &a["palette"]
    };
    let ids: Vec<String> = if let Some(arr) = palette.as_array() {
        arr.iter()
            .map(|v| {
                v.as_str()
                    .map(|s| bare(s).to_owned())
                    .ok_or("palette must contain block ids")
            })
            .collect::<Result<_, _>>()?
    } else {
        palette_by_name(palette.as_str().unwrap_or("solid"))?
            .block_ids()
            .map(|s| bare(s).to_owned())
            .collect()
    };
    let explicit = palette.is_array();
    if explicit && a["block"].is_null() && a["brush"].is_null() {
        a["block"] = json!(format!(
            "minecraft:{}",
            ids.iter()
                .find(|id| !id.ends_with("_stairs") && !id.ends_with("_slab"))
                .ok_or("include a full block in palette")?
        ));
    }
    let mut brush = super::building::parse_brush(&a)?;
    if a["brush"].is_object()
        && a["block"].is_null()
        && a["brush"]["kind"].as_str().is_some_and(|k| k != "solid")
    {
        let full: Vec<_> = ids
            .iter()
            .map(|id| format!("minecraft:{id}"))
            .filter(|s| nucleation::blockpedia::get_block(s).is_some_and(|f| f.is_full_cube()))
            .collect();
        let pal =
            nucleation::building::BlockPalette::from_block_ids(full.iter().map(String::as_str));
        if pal.is_empty() {
            return Err(
                "colored brushes require a palette containing full blocks with known colors".into(),
            );
        }
        brush.set_palette(std::sync::Arc::new(pal));
    }
    let allowed: HashSet<_> = ids.into_iter().collect();
    let keep = a["mode"] == "keep_existing";
    s.with_ws_mut(id, |ws| {
        let mut counts = [0usize; 3];
        for ([bx, by, bz], segments) in bins {
            let field = |p: V| {
                let d = if let Some(shape)=&revolution {
                    shape.signed_distance(p)
                } else if sphere {
                    let q = sub(p, center);
                    let k = norm(std::array::from_fn(|i| q[i] / radii[i]));
                    let g = norm(std::array::from_fn(|i| q[i] / radii[i].powi(2)));
                    if g == 0. {
                        -radii.into_iter().fold(f64::MAX, f64::min)
                    } else {
                        k * (k - 1.) / g
                    }
                } else {
                    segments.iter().map(|&s| distance(p, s)).fold(f64::INFINITY, f64::min) - radius
                };
                if shell > 0. {
                    d.max(-d - shell)
                } else {
                    d
                }
            };
            for x in bx * 4..bx * 4 + 4 {
                for y in by * 4..by * 4 + 4 {
                    for z in bz * 4..bz * 4 + 4 {
                        let p = [x, y, z].map(f64::from);
                        let d = field(p);
                        if d > 0.88 || (keep && ws.cell_state(x, y, z, false).is_some()) {
                            continue;
                        }
                        let on_spine = !spine.is_empty() && spine.contains(&[x, y, z]);
                        if carve {
                            if (d <= 0. || on_spine) && ws.cell_state(x, y, z, false).is_some() {
                                ws.put((x, y, z), "air")?;
                                counts[0] += 1;
                            }
                            continue;
                        }
                        let g: V = std::array::from_fn(|i| {
                            let mut step = [0.; 3];
                            step[i] = 0.01;
                            field(add(p, step)) - field(sub(p, step))
                        });
                        let [nx, ny, nz] = g.map(|v| v / norm(g).max(1e-12));
                        let Some(bs) = brush.get_block(x, y, z, (nx, ny, nz)) else { continue };
                        let name = bare(bs.name.as_str());
                        let base = match name {
                            "quartz_block" => "quartz",
                            "purpur_block" => "purpur",
                            "bamboo_mosaic" => "bamboo_mosaic",
                            _ => name.strip_suffix("_planks").or_else(|| name.strip_suffix('s')).unwrap_or(name),
                        };
                        let slab = format!("{base}_slab");
                        let stair = format!("{base}_stairs");
                        let (sl,st)=if args["smooth"]==false{(false,false)}else{(allowed.contains(&slab), allowed.contains(&stair))};
                        let fit = if d < -0.88 {
                            Fit::Cube
                        } else if !sl && !st {
                            if d <= 0. {
                                Fit::Cube
                            } else {
                                Fit::Empty
                            }
                        } else {
                            contour::fit(|offset| field(add(p, offset)) <= 0., sl, st)
                        };
                        let (state, k) = match fit {
                            Fit::Empty if on_spine || (is_path && d <= 0. && shell == 0.) => (bs.to_string(), 0),
                            Fit::Empty => continue,
                            Fit::Cube => (bs.to_string(), 0),
                            Fit::Slab(half) => (format!("minecraft:{slab}[type={half},waterlogged=false]"), 1),
                            Fit::Stair { half, facing, shape } => (format!("minecraft:{stair}[facing={facing},half={half},shape={shape},waterlogged=false]"), 2),
                        };
                        ws.put((x, y, z), &state)?;
                        counts[k] += 1;
                    }
                }
            }
        }
        let mut result = ws.summary_json();
        result["fitted"] = json!({"full":counts[0],"slabs":counts[1],"stairs":counts[2]});
        Ok(result)
    })
}
