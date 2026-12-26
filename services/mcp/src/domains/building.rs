//! `building.*` domain — native Nucleation procedural shapes (`sphere`, `cuboid`, `ellipsoid`,
//! `cylinder`, `cone`, `torus`, `pyramid`, `disk`, `line`, `bezier`, `hollow`), brushes
//! (`solid`, `color`, `gradient`, `shaded`), and schematic transforms (`flip`, `rotate`, `translate`).

use std::sync::Arc;

use nucleation::building::{
    check_shape_args, check_shape_bounds, palette_by_name, BezierCurve, BrushEnum, BuildingTool, ColorBrush, Cone, Cuboid, Cylinder,
    Disk, Ellipsoid, FillMode, Hollow, Line, LinearGradientBrush, Pyramid, ShadedBrush, ShapeEnum,
    SolidBrush, Sphere, Torus,
};
use nucleation::BlockState;
use serde_json::{json, Value};

use crate::domains::{int_arg, parse_p3};
use crate::registry::{OpRegistry, OpSpec};
use crate::session::WorkspaceKind;

fn parse_f3(v: &Value, field: &str) -> Result<(f64, f64, f64), String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{field} must be a 3-element number array [x,y,z]"))?;
    if arr.len() != 3 {
        return Err(format!("{field} must have 3 elements"));
    }
    let a = arr[0].as_f64().ok_or_else(|| format!("{field}[0] must be numeric"))?;
    let b = arr[1].as_f64().ok_or_else(|| format!("{field}[1] must be numeric"))?;
    let c = arr[2].as_f64().ok_or_else(|| format!("{field}[2] must be numeric"))?;
    Ok((a, b, c))
}

fn parse_rgb(v: &Value, field: &str) -> Result<(u8, u8, u8), String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{field} must be an RGB array [r,g,b]"))?;
    if arr.len() != 3 {
        return Err(format!("{field} must have 3 elements [r,g,b]"));
    }
    let channel = |i: usize| {
        arr[i]
            .as_u64()
            .and_then(|v| u8::try_from(v).ok())
            .ok_or_else(|| format!("{field}[{i}] must be 0..=255"))
    };
    Ok((channel(0)?, channel(1)?, channel(2)?))
}

fn parse_shape(args: &Value) -> Result<ShapeEnum, String> {
    let kind = args
        .get("shape")
        .and_then(Value::as_str)
        .ok_or("missing string `shape` (revolve|sphere|cuboid|ellipsoid|cylinder|cone|torus|pyramid|disk|line|bezier)")?;

    let mut shape = match kind.to_ascii_lowercase().as_str() {
        "sphere" => {
            let center = args
                .get("center")
                .map(|v| parse_p3(v, "center"))
                .transpose()?
                .unwrap_or((0, 0, 0));
            let radius = args.get("radius").and_then(Value::as_f64).ok_or("sphere requires `radius`")?;
            ShapeEnum::Sphere(Sphere::new(center, radius))
        }
        "cuboid" | "box" => {
            let p1 = parse_p3(args.get("min").ok_or("cuboid requires `min`")?, "min")?;
            let p2 = parse_p3(args.get("max").ok_or("cuboid requires `max`")?, "max")?;
            ShapeEnum::Cuboid(Cuboid::new(p1, p2))
        }
        "ellipsoid" => {
            let center = args
                .get("center")
                .map(|v| parse_p3(v, "center"))
                .transpose()?
                .unwrap_or((0, 0, 0));
            let radii = parse_f3(args.get("radii").ok_or("ellipsoid requires `radii` [rx,ry,rz]")?, "radii")?;
            ShapeEnum::Ellipsoid(Ellipsoid::new(center, radii))
        }
        "cylinder" => {
            let base = args
                .get("center")
                .map(|v| parse_f3(v, "center"))
                .transpose()?
                .unwrap_or((0.0, 0.0, 0.0));
            let axis = args
                .get("axis")
                .map(|v| parse_f3(v, "axis"))
                .transpose()?
                .unwrap_or((0.0, 1.0, 0.0));
            let radius = args.get("radius").and_then(Value::as_f64).ok_or("cylinder requires `radius`")?;
            let height = args.get("height").and_then(Value::as_f64).ok_or("cylinder requires `height`")?;
            ShapeEnum::Cylinder(Cylinder::new(base, axis, radius, height))
        }
        "cone" => {
            let apex = args
                .get("center")
                .or_else(|| args.get("apex"))
                .map(|v| parse_f3(v, "apex"))
                .transpose()?
                .unwrap_or((0.0, 0.0, 0.0));
            let axis = args
                .get("axis")
                .map(|v| parse_f3(v, "axis"))
                .transpose()?
                .unwrap_or((0.0, -1.0, 0.0));
            let radius = args.get("radius").and_then(Value::as_f64).ok_or("cone requires `radius`")?;
            let height = args.get("height").and_then(Value::as_f64).ok_or("cone requires `height`")?;
            ShapeEnum::Cone(Cone::new(apex, axis, radius, height))
        }
        "torus" => {
            let center = args
                .get("center")
                .map(|v| parse_f3(v, "center"))
                .transpose()?
                .unwrap_or((0.0, 0.0, 0.0));
            let major = args.get("major_radius").and_then(Value::as_f64).ok_or("torus requires `major_radius`")?;
            let minor = args.get("minor_radius").and_then(Value::as_f64).ok_or("torus requires `minor_radius`")?;
            let axis = args
                .get("axis")
                .map(|v| parse_f3(v, "axis"))
                .transpose()?
                .unwrap_or((0.0, 1.0, 0.0));
            ShapeEnum::Torus(Torus::new(center, major, minor, axis))
        }
        "pyramid" => {
            let base = args
                .get("center")
                .map(|v| parse_f3(v, "center"))
                .transpose()?
                .unwrap_or((0.0, 0.0, 0.0));
            let half = args.get("half_size").and_then(Value::as_f64).unwrap_or(8.0);
            let height = args.get("height").and_then(Value::as_f64).ok_or("pyramid requires `height`")?;
            let axis = args
                .get("axis")
                .map(|v| parse_f3(v, "axis"))
                .transpose()?
                .unwrap_or((0.0, 1.0, 0.0));
            ShapeEnum::Pyramid(Pyramid::new(base, (half, half), height, axis))
        }
        "disk" => {
            let center = args
                .get("center")
                .map(|v| parse_f3(v, "center"))
                .transpose()?
                .unwrap_or((0.0, 0.0, 0.0));
            let radius = args.get("radius").and_then(Value::as_f64).ok_or("disk requires `radius`")?;
            let normal = args
                .get("normal")
                .map(|v| parse_f3(v, "normal"))
                .transpose()?
                .unwrap_or((0.0, 1.0, 0.0));
            let thickness = args.get("thickness").and_then(Value::as_f64).unwrap_or(1.0);
            ShapeEnum::Disk(Disk::new(center, radius, normal, thickness))
        }
        "line" => {
            let start = parse_f3(args.get("start").ok_or("line requires `start`")?, "start")?;
            let end = parse_f3(args.get("end").ok_or("line requires `end`")?, "end")?;
            let thickness = args.get("thickness").and_then(Value::as_f64).unwrap_or(1.0);
            ShapeEnum::Line(Line::new(start, end, thickness))
        }
        "bezier" => {
            let pts_arr = args
                .get("points")
                .and_then(Value::as_array)
                .ok_or("bezier requires `points` array of [x,y,z]")?;
            if pts_arr.is_empty() || pts_arr.len() > 1024 {
                return Err("bezier `points` needs 1 to 1024 entries".into());
            }
            let mut pts = Vec::with_capacity(pts_arr.len());
            for (i, p) in pts_arr.iter().enumerate() {
                pts.push(parse_f3(p, &format!("points[{i}]"))?);
            }
            let thickness = args.get("thickness").and_then(Value::as_f64).unwrap_or(1.5);
            let resolution = args.get("resolution").and_then(Value::as_u64).unwrap_or(64).min(4096) as u32;
            ShapeEnum::BezierCurve(BezierCurve::new(pts, thickness, resolution))
        }
        other => return Err(format!("unknown shape {other:?}")),
    };

    if let Some(t) = args.get("hollow").and_then(Value::as_u64) {
        if t > 0 {
            shape = ShapeEnum::Hollow(Hollow::new(shape, t as u32));
        }
    }
    Ok(shape)
}

pub(super) fn parse_brush(args: &Value) -> Result<BrushEnum, String> {
    let palette_name = args
        .get("palette")
        .and_then(Value::as_str)
        .unwrap_or("solid");
    if let Some(block) = args.get("block").and_then(Value::as_str) {
        let bs = BlockState::from_block_string(block)
            .map_err(|e| format!("invalid block {block:?}: {e}"))?;
        return Ok(BrushEnum::Solid(SolidBrush::new(bs)));
    }
    if let Some(brush) = args.get("brush") {
        if let Some(s) = brush.as_str() {
            let bs = BlockState::from_block_string(s)
                .map_err(|e| format!("invalid block {s:?}: {e}"))?;
            return Ok(BrushEnum::Solid(SolidBrush::new(bs)));
        }
        let kind = brush
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("solid");
        let pal_name = brush
            .get("palette")
            .and_then(Value::as_str)
            .unwrap_or(palette_name);
        match kind {
            "solid" => {
                let s = brush
                    .get("block")
                    .and_then(Value::as_str)
                    .ok_or("solid brush requires `block`")?;
                let bs = BlockState::from_block_string(s)?;
                return Ok(BrushEnum::Solid(SolidBrush::new(bs)));
            }
            "color" => {
                let (r, g, b) = parse_rgb(brush.get("rgb").ok_or("color brush requires `rgb`")?, "rgb")?;
                let cb = ColorBrush::with_palette(r, g, b, Arc::new(palette_by_name(pal_name)?));
                return Ok(BrushEnum::Color(cb));
            }
            "shaded" => {
                let rgb = parse_rgb(brush.get("rgb").ok_or("shaded brush requires `rgb`")?, "rgb")?;
                let light = brush
                    .get("light_dir")
                    .map(|v| parse_f3(v, "light_dir"))
                    .transpose()?
                    .unwrap_or((0.6, 0.8, 0.4));
                let sb = ShadedBrush::new(rgb, light).with_palette(Arc::new(palette_by_name(pal_name)?));
                return Ok(BrushEnum::Shaded(sb));
            }
            "gradient" => {
                let p1 = parse_p3(brush.get("from").ok_or("gradient brush requires `from`")?, "from")?;
                let p2 = parse_p3(brush.get("to").ok_or("gradient brush requires `to`")?, "to")?;
                let (c1, c2) = if let (Some(a), Some(b)) = (brush.get("from_rgb"), brush.get("to_rgb")) {
                    (parse_rgb(a, "from_rgb")?, parse_rgb(b, "to_rgb")?)
                } else if let Some(stops_arr) = brush.get("stops").and_then(Value::as_array) {
                    if stops_arr.len() < 2 {
                        return Err("gradient brush `stops` requires at least 2 entries".into());
                    }
                    let first = stops_arr.first().unwrap();
                    let last = stops_arr.last().unwrap();
                    (
                        parse_rgb(first.get("rgb").ok_or("stop requires `rgb`")?, "stops[0].rgb")?,
                        parse_rgb(last.get("rgb").ok_or("stop requires `rgb`")?, "stops[-1].rgb")?,
                    )
                } else {
                    return Err("gradient brush requires `from_rgb`/`to_rgb` or `stops`".into());
                };
                let gb = LinearGradientBrush::new(p1, c1, p2, c2)
                    .with_palette(Arc::new(palette_by_name(pal_name)?));
                return Ok(BrushEnum::Linear(gb));
            }
            other => return Err(format!("unknown brush kind {other:?}")),
        }
    }
    Ok(BrushEnum::Solid(SolidBrush::new(BlockState::new("minecraft:stone"))))
}

pub fn register(reg: &mut OpRegistry) {
    reg.register_domain(
        "building",
        "Native Nucleation BuildingTool parametric shapes (revolve, sphere, cuboid, ellipsoid, cylinder, cone, torus, pyramid, disk, line, bezier, hollow), RGB/shaded/gradient brushes, and schematic transforms.",
    );

    reg.register(OpSpec {
        name: "building.shape",
        domain: "building",
        summary: "Fill or hollow a parametric 3D shape (`revolve` using [height,radius] profile stations, `sphere`, `cuboid`, `ellipsoid`, `cylinder`, `cone`, `torus`, `pyramid`, `disk`, `line`, `bezier`) or fit a smooth sphere, diagonal or spline using palette slabs and stairs with a solid, RGB color, shaded, or linear-gradient brush.",
        tags: &["building", "shape", "brush", "revolve", "sphere", "torus", "cylinder", "hollow", "gradient"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["shape"],
            "properties": {
                "shape": { "type": "string", "enum": ["revolve", "sphere", "cuboid", "ellipsoid", "cylinder", "cone", "torus", "pyramid", "disk", "line", "bezier","spline","diagonal"] },
                "center": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                "min": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "max": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 },
                "radius": { "type": "number" },
                "profile": {"type":"array", "minItems":2,"maxItems":256,"items":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},"description":"Revolve [height, radius] pairs with strictly increasing heights around axis through center (defaults +Y, origin). Linear tapers and closed ends."},
                "radii": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                "major_radius": { "type": "number" },
                "minor_radius": { "type": "number" },
                "height": { "type": "number" },
                "half_size": { "type": "number" },
                "thickness": { "type": "number" },
                "apex": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "Cone tip; same as `center` for a cone" },
                "resolution": { "type": "integer", "minimum": 1, "maximum": 4096, "default": 64, "description": "Bezier sample count" },
                "axis": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                "normal": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                "start": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                "end": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
                "points": { "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 } },
                "hollow": { "type": "integer", "minimum": 0 },
                "block": { "type": "string" },
                "brush": { "type": "object" },
                "palette": { "type": ["string","array"],"items":{"type":"string"} }, "smooth":{"type":"boolean","description":"Fit palette slabs and stairs to revolve, sphere, ellipsoid, line, diagonal, bezier or spline."},
                "mode": { "type": "string", "enum": ["replace", "keep_existing"], "default": "replace" }
            }
        }),
        ts_sig: "(args: { shape: string; profile?: [number, number][]; axis?: P3; smooth?: boolean; palette?: string|string[]; start?: P3; end?: P3; points?: P3[]; center?: P3; radius?: number; block?: string; brush?: any; hollow?: number; mode?: 'replace'|'keep_existing'; [k: string]: any }): { blocks: number; bounds: any }",
        handler: Arc::new(|sessions, ws_id, args| {
            if smooth(args){return super::curves::draw(sessions,ws_id,args,false)}
            check_shape_args(args)?;
            let shape = parse_shape(args)?;
            check_shape_bounds(&shape)?;
            let brush = parse_brush(args)?;
            let fill_mode = match args.get("mode").and_then(Value::as_str).unwrap_or("replace") {
                "keep_existing" => FillMode::KeepExisting,
                _ => FillMode::Replace,
            };
            sessions.with_ws_mut(ws_id, |ws| {
                if ws.kind == WorkspaceKind::Hdl {
                    let schem = ws.materialized_schematic()?;
                    ws.schematic = schem;
                    ws.kind = WorkspaceKind::Schematic;
                    ws.hdl = None;
                }
                let mut tool = BuildingTool::new(&mut ws.schematic);
                tool.fill_enum_masked(&shape, &brush, &fill_mode);
                Ok(ws.summary_json())
            })
        }),
    });

    reg.register(OpSpec {
        name: "building.transform",
        domain: "building",
        summary: "Transform the entire schematic in-place (`flip_x`, `flip_y`, `flip_z`, `rotate_x`, `rotate_y`, `rotate_z`, or `translate`).",
        tags: &["building", "transform", "rotate", "flip", "mirror", "translate"],
        mutates: true,
        long_running: false,
        args_schema: json!({
            "type": "object",
            "required": ["op"],
            "properties": {
                "op": { "type": "string", "enum": ["flip_x", "flip_y", "flip_z", "rotate_x", "rotate_y", "rotate_z", "translate"] },
                "degrees": { "type": "integer", "description": "90, 180, or 270 for rotate_*" },
                "offset": { "type": "array", "items": { "type": "integer" }, "minItems": 3, "maxItems": 3 }
            }
        }),
        ts_sig: "(args: { op: 'flip_x'|'flip_y'|'flip_z'|'rotate_x'|'rotate_y'|'rotate_z'|'translate'; degrees?: number; offset?: P3 }): { blocks: number; bounds: any }",
        handler: Arc::new(|sessions, ws_id, args| {
            let op = args.get("op").and_then(Value::as_str).ok_or("missing `op`")?;
            let deg = int_arg(args, "degrees")?.unwrap_or(90);
            let offset = args
                .get("offset")
                .map(|v| parse_p3(v, "offset"))
                .transpose()?;
            sessions.with_ws_mut(ws_id, |ws| {
                if ws.kind == WorkspaceKind::Hdl {
                    let schem = ws.materialized_schematic()?;
                    ws.schematic = schem;
                    ws.kind = WorkspaceKind::Schematic;
                    ws.hdl = None;
                }
                match op {
                    "flip_x" => ws.schematic.flip_x(),
                    "flip_y" => ws.schematic.flip_y(),
                    "flip_z" => ws.schematic.flip_z(),
                    "rotate_x" => ws.schematic.rotate_x(deg)?,
                    "rotate_y" => ws.schematic.rotate_y(deg)?,
                    "rotate_z" => ws.schematic.rotate_z(deg)?,
                    "translate" => {
                        let (dx, dy, dz) = offset.ok_or("translate requires `offset` [dx,dy,dz]")?;
                        ws.schematic.translate(dx, dy, dz)?;
                    }
                    other => return Err(format!("unknown transform op {other:?}")),
                }
                Ok(ws.summary_json())
            })
        }),
    });
}

pub(crate) fn smooth(a: &Value) -> bool {
    let kind = a["shape"].as_str();
    let uses_detail = [&a["palette"], &a["brush"]["palette"]]
        .into_iter()
        .any(|p| p.is_array() || matches!(p.as_str(), Some("decorative" | "all")));
    matches!(kind, Some("spline" | "diagonal" | "revolve"))
        || a["smooth"] == true
        || a["palette"].is_array()
        || (matches!(kind, Some("sphere" | "ellipsoid" | "line" | "bezier"))
            && a["smooth"] != false
            && uses_detail)
}
