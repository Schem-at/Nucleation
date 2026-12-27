//! Domain modules registered into [`crate::registry::OpRegistry`].

pub mod blockpedia;
pub mod building;
pub mod collab;
pub mod export;
pub mod hdl;
pub mod live;
pub mod schematic;
pub mod sdf;
pub mod sim;
pub mod slime;
pub mod voxelize;

use crate::registry::OpRegistry;

/// Build the complete default `OpRegistry` containing every Nucleation domain.
pub fn build_registry() -> OpRegistry {
    let mut reg = OpRegistry::new();
    hdl::register(&mut reg);
    sim::register(&mut reg);
    slime::register(&mut reg);
    schematic::register(&mut reg);
    building::register(&mut reg);
    sdf::register(&mut reg);
    voxelize::register(&mut reg);
    export::register(&mut reg);
    live::register(&mut reg);
    blockpedia::register(&mut reg);
    collab::register(&mut reg);
    terrain::register(&mut reg);
    scene::register(&mut reg);
    ui::register(&mut reg);
    reg
}

/// Minecraft's own limit on block coordinates. Two of them add up without overflowing an `i32`.
pub(crate) const WORLD_LIMIT: u32 = 30_000_000;

/// The widest area one wiring call may cover. A wire is built block by block, so a stray
/// coordinate would otherwise fill the memory before anything could report it.
const MAX_BOARD_SPAN: i32 = 65_536;

pub(crate) fn check_world(p: (i32, i32, i32)) -> Result<(), String> {
    if [p.0, p.1, p.2].iter().any(|v| v.unsigned_abs() > WORLD_LIMIT) {
        return Err(format!("{p:?} is outside +/-30,000,000"));
    }
    Ok(())
}

/// Refuse points outside the world, or too far apart to wire together.
pub(crate) fn check_span(
    points: impl IntoIterator<Item = (i32, i32, i32)>,
) -> Result<(), String> {
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for (x, y, z) in points {
        check_world((x, y, z))?;
        for (i, v) in [x, y, z].into_iter().enumerate() {
            lo[i] = lo[i].min(v);
            hi[i] = hi[i].max(v);
        }
    }
    for i in 0..3 {
        if lo[i] < hi[i] && hi[i] - lo[i] > MAX_BOARD_SPAN {
            return Err(format!(
                "points {} blocks apart; one call may cover at most {MAX_BOARD_SPAN}",
                hi[i] - lo[i]
            ));
        }
    }
    Ok(())
}

/// Read an optional 32-bit integer. `as i32` would turn 4294967296 into 0.
pub(crate) fn int_arg(args: &serde_json::Value, key: &str) -> Result<Option<i32>, String> {
    match args.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .map(Some)
            .ok_or_else(|| format!("`{key}` must be a 32-bit integer, got {v}")),
    }
}

/// Check the arguments against the types in the operation's schema. Handlers read with
/// `as_u64` and the like, which take a wrong type for a missing value and use the default.
pub(crate) fn check_arg_types(
    schema: &serde_json::Value,
    args: &serde_json::Value,
) -> Result<(), String> {
    use serde_json::Value;
    let fields = match args {
        Value::Null => return Ok(()),
        Value::Object(fields) => fields,
        other => return Err(format!("arguments must be an object, got {}", brief(other))),
    };
    for (key, value) in fields {
        let expected = &schema["properties"][key]["type"];
        let is = |t: &Value| match t.as_str() {
            Some("string") => value.is_string(),
            Some("integer") => value.is_i64() || value.is_u64(),
            Some("number") => value.is_number(),
            Some("boolean") => value.is_boolean(),
            Some("array") => value.is_array(),
            Some("object") => value.is_object(),
            _ => true,
        };
        let ok = match expected {
            Value::Array(any) => any.iter().any(is),
            one => is(one),
        };
        // Clients send null for an option they leave out.
        if !ok && !value.is_null() {
            return Err(format!("`{key}` must be {expected}, got {}", brief(value)));
        }
    }
    Ok(())
}

fn brief(v: &serde_json::Value) -> String {
    let text = v.to_string();
    match text.char_indices().nth(80) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text,
    }
}

/// Helper: parse `[x, y, z]` JSON array into `(i32, i32, i32)`.
pub(crate) fn parse_p3(v: &serde_json::Value, field: &str) -> Result<(i32, i32, i32), String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{field} must be a 3-element integer array [x,y,z]"))?;
    if arr.len() != 3 {
        return Err(format!("{field} must have exactly 3 elements [x,y,z]"));
    }
    let axis = |i: usize| {
        arr[i]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .filter(|v| v.unsigned_abs() <= WORLD_LIMIT)
            .ok_or_else(|| format!("{field}[{i}] must be an integer within +/-30,000,000"))
    };
    Ok((axis(0)?, axis(1)?, axis(2)?))
}

/// Move a block, refusing coordinates outside Minecraft's world limit.
pub(crate) fn add_p3(
    p: (i32, i32, i32),
    by: (i32, i32, i32),
) -> Result<(i32, i32, i32), String> {
    let axis = |a: i32, b: i32| {
        a.checked_add(b)
            .filter(|v| v.unsigned_abs() <= WORLD_LIMIT)
            .ok_or_else(|| format!("{p:?} moved by {by:?} is outside +/-30,000,000"))
    };
    Ok((axis(p.0, by.0)?, axis(p.1, by.1)?, axis(p.2, by.2)?))
}

/// Longest run one simulation call may request; matches the `sim.step` schema.
pub(crate) const MAX_SIM_TICKS: u64 = 10_000_000;

/// Helper: read an optional tick count, refusing runs that would hold the
/// workspace lock for hours.
pub(crate) fn tick_arg(args: &serde_json::Value, key: &str, default: u64) -> Result<u64, String> {
    let ticks = args
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(default);
    if ticks > MAX_SIM_TICKS {
        return Err(format!(
            "`{key}` is {ticks}; one call may run at most {MAX_SIM_TICKS} ticks"
        ));
    }
    Ok(ticks)
}

/// Helper: parse array of `[x, y, z]` coordinates.
pub(crate) fn parse_p3_list(
    v: &serde_json::Value,
    field: &str,
) -> Result<Vec<(i32, i32, i32)>, String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{field} must be an array of [x,y,z] points"))?;
    arr.iter()
        .enumerate()
        .map(|(i, item)| parse_p3(item, &format!("{field}[{i}]")))
        .collect()
}

pub(crate) fn parse_dir(s: &str) -> Result<nucleation_hdl::routing::Dir, String> {
    use nucleation_hdl::routing::Dir;
    match s.to_ascii_lowercase().as_str() {
        "north" | "n" | "-z" => Ok(Dir::North),
        "south" | "s" | "+z" => Ok(Dir::South),
        "east" | "e" | "+x" => Ok(Dir::East),
        "west" | "w" | "-x" => Ok(Dir::West),
        other => Err(format!(
            "invalid direction {other:?}; expected north|south|east|west"
        )),
    }
}
mod curves;
#[cfg(feature = "mesh")]
mod mesh;
pub(crate) mod scene;
mod terrain;
mod ui;

use crate::session::SessionManager;
use serde_json::{json, Value};
type Operation = fn(&SessionManager, &str, &Value, &str) -> Result<Value, String>;
fn op(
    reg: &mut OpRegistry,
    name: &'static str,
    summary: &'static str,
    mutates: bool,
    fields: &'static str,
    run: Operation,
) {
    let domain = name.split_once('.').unwrap().0;
    let mut properties = json!({});
    let mut required = Vec::new();
    for field in fields.split_whitespace() {
        let (key, ty) = field.split_once(':').unwrap();
        if !key.ends_with('?') {
            required.push(key);
        }
        properties[key.trim_end_matches('?')] = match ty {
            "p" => json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"integer"}}),
            "v" => json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}}),
            "palette" => json!({"type":["array","string"]}),
            _ => json!({"type":ty}),
        };
    }
    reg.register(crate::registry::OpSpec {
        name,
        domain,
        summary,
        tags: &[],
        mutates,
        long_running: false,
        args_schema: json!({"type":"object","properties":properties,"required":required}),
        ts_sig: "(args: Record<string, any>): any",
        handler: std::sync::Arc::new(move |s, id, a| run(s, id, a, name)),
    });
}

fn box3(a: &Value) -> Result<([i32; 3], [i32; 3]), String> {
    let lo: [i32; 3] =
        serde_json::from_value(a["min"].clone()).map_err(|_| "expected min [x,y,z]")?;
    let hi: [i32; 3] =
        serde_json::from_value(a["max"].clone()).map_err(|_| "expected max [x,y,z]")?;
    if (0..3).any(|i| lo[i] > hi[i] || lo[i] < -30_000_000 || hi[i] > 30_000_000) {
        return Err("invalid inclusive box".into());
    }
    Ok((lo, hi))
}
