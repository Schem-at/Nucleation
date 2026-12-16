//! Domain modules registered into [`crate::registry::OpRegistry`].

pub mod blockpedia;
pub mod building;
pub mod collab;
pub mod export;
pub mod hdl;
pub mod schematic;
pub mod sdf;
pub mod sim;
pub mod voxelize;

use crate::registry::OpRegistry;

/// Build the complete default `OpRegistry` containing every Nucleation domain.
pub fn build_registry() -> OpRegistry {
    let mut reg = OpRegistry::new();
    hdl::register(&mut reg);
    sim::register(&mut reg);
    schematic::register(&mut reg);
    building::register(&mut reg);
    sdf::register(&mut reg);
    voxelize::register(&mut reg);
    export::register(&mut reg);
    blockpedia::register(&mut reg);
    collab::register(&mut reg);
    reg
}

/// Helper: parse `[x, y, z]` JSON array into `(i32, i32, i32)`.
pub(crate) fn parse_p3(v: &serde_json::Value, field: &str) -> Result<(i32, i32, i32), String> {
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{field} must be a 3-element integer array [x,y,z]"))?;
    if arr.len() != 3 {
        return Err(format!("{field} must have exactly 3 elements [x,y,z]"));
    }
    let x = arr[0]
        .as_i64()
        .ok_or_else(|| format!("{field}[0] must be an integer"))? as i32;
    let y = arr[1]
        .as_i64()
        .ok_or_else(|| format!("{field}[1] must be an integer"))? as i32;
    let z = arr[2]
        .as_i64()
        .ok_or_else(|| format!("{field}[2] must be an integer"))? as i32;
    Ok((x, y, z))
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
