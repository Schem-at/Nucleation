//! High-speed JNI layer exposing the full `nucleation` core library (all 6 pillars)
//! to both Fabric and Spigot/Paper servers via the packed little-endian `NBG1` wire format.
//!
//! Class: `io.schemat.nucleation.tick.NucleationCoreBridge`
//!
//! # `NBG1` Wire Format (all integers little-endian)
//! - Magic: 4 bytes `"NBG1"`
//! - `originX, originY, originZ`: 3 x `i32`
//! - `sizeX, sizeY, sizeZ`: 3 x `i32`
//! - `paletteLen`: `u32`
//!   - Each entry: `u16` byte length + UTF-8 blockstate string
//! - `blockCount`: `u32`
//!   - Each non-air block: `dx: i32`, `dy: i32`, `dz: i32`, `palIdx: u32` (16 bytes/block, relative to origin)
//! - `metaJsonLen`: `u32` + UTF-8 JSON metadata string

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use jni::objects::{JByteArray, JClass, JIntArray, JString};
use jni::sys::{jboolean, jfloat, jint, JNI_TRUE};
use jni::JNIEnv;

use nucleation::autostack::{detect_structures, resize_json, Structure};
use nucleation::blockpedia::color::spaces::ColorSpaceConverter;
use nucleation::blockpedia::{get_block, ExtendedColorData};
use nucleation::building::{
    check_shape_args, check_shape_bounds, palette_by_name, BezierCurve, BlockPalette, BrushEnum, BuildingTool, ColorBrush, Cone, Cuboid,
    Cylinder, Disk, Ellipsoid, FillMode, Hollow, Line, LinearGradientBrush, Pyramid, ShadedBrush,
    ShapeEnum, SolidBrush, Sphere, Torus,
};
use nucleation::diff::{diff, diff_identity, DiffSpec};
use nucleation::fingerprint::{fingerprint, FingerprintSpec};
use nucleation::formats::manager::get_manager;
use nucleation::meshing::{MeshConfig, ResourcePackSource};
use nucleation::processing::TransformPlan;
use nucleation::routing::blocks as rblocks;
use nucleation::routing::{
    drc, drc_schematic, violations_json, DrcOptions, NetRoute, Pos as RPos, RedstoneRouter,
    RouteError, Workspace,
};
use nucleation::sdf::{
    auto_bounds, checked_sample_volume, face_mask, Channel, Condition, Field, FluidLayer, Material,
    MaterialLayer, SampleBounds, ScatterFace, ScatterRule, VoxelPipeline, MAX_SDF_SAMPLE_VOLUME,
};
use nucleation::voxelize::{MeshModel, VoxelizeOptions};
use nucleation::{BlockState, UniversalSchematic};
use serde_json::{json, Value};

use crate::{catch_panic, throw_runtime};

const NBG1_MAGIC: &[u8; 4] = b"NBG1";
const NBG1_HEADER_BYTES: usize = 4 + 6 * 4 + 4; // magic + origin(3) + size(3) + paletteLen

/// Maximum single-axis span accepted for an NBG1 grid / materialized schematic.
const MAX_NBG1_AXIS: i64 = 4_096;
/// Maximum total bounding-box volume (`sizeX * sizeY * sizeZ`) accepted for an
/// NBG1 grid (matches the 64M-block capture limit in Fabric & Spigot).
const MAX_NBG1_VOLUME: u64 = 67_108_864;
/// Dense volume threshold above which sparse block grids must maintain a minimum
/// occupancy density (`volume <= blocks.len() * MAX_SPARSE_VOXELS_PER_BLOCK`) so
/// a tiny hostile payload with two far-apart blocks cannot trigger an OOM.
const SPARSE_VOLUME_GUARD_THRESHOLD: u64 = 4_194_304;
const MAX_SPARSE_VOXELS_PER_BLOCK: u64 = 1_024;
/// Maximum palette entries allowed in an NBG1 payload.
const MAX_NBG1_PALETTE: usize = 65_536;
/// Maximum non-air block records allowed in an NBG1 payload (matches Java cap).
const MAX_NBG1_BLOCKS: usize = 2_000_000;
/// Maximum gradient stops accepted by `palette_gradient` (in-game callers use <= 24).
pub const MAX_GRADIENT_STEPS: usize = 64;

// ============================================================================
// JNI Helpers
// ============================================================================

fn read_jstring(env: &mut JNIEnv<'_>, s: &JString<'_>) -> Result<String, String> {
    if s.is_null() {
        return Ok(String::new());
    }
    env.get_string(s)
        .map(String::from)
        .map_err(|e| format!("get_string: {e}"))
}

fn read_jbytes(env: &JNIEnv<'_>, arr: &JByteArray<'_>) -> Result<Vec<u8>, String> {
    if arr.is_null() {
        return Ok(Vec::new());
    }
    env.convert_byte_array(arr)
        .map_err(|e| format!("convert_byte_array: {e}"))
}

fn read_jints(env: &JNIEnv<'_>, arr: &JIntArray<'_>) -> Result<Vec<i32>, String> {
    if arr.is_null() {
        return Ok(Vec::new());
    }
    let len = env
        .get_array_length(arr)
        .map_err(|e| format!("get_array_length: {e}"))?;
    let mut buf = vec![0i32; len as usize];
    if len > 0 {
        env.get_int_array_region(arr, 0, &mut buf)
            .map_err(|e| format!("get_int_array_region: {e}"))?;
    }
    Ok(buf)
}

fn to_jbytes<'local>(env: &mut JNIEnv<'local>, res: Result<Vec<u8>, String>) -> JByteArray<'local> {
    match res {
        Ok(bytes) => match env.byte_array_from_slice(&bytes) {
            Ok(arr) => arr,
            Err(e) => {
                throw_runtime(env, &format!("byte_array_from_slice: {e}"));
                JByteArray::default()
            }
        },
        Err(msg) => {
            throw_runtime(env, &msg);
            JByteArray::default()
        }
    }
}

fn to_jstring<'local>(env: &mut JNIEnv<'local>, res: Result<String, String>) -> JString<'local> {
    match res {
        Ok(text) => match env.new_string(&text) {
            Ok(s) => s,
            Err(e) => {
                throw_runtime(env, &format!("new_string: {e}"));
                JString::default()
            }
        },
        Err(msg) => {
            throw_runtime(env, &msg);
            JString::default()
        }
    }
}

// ============================================================================
// NBG1 Packed Binary Wire Format
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nbg1Grid {
    pub origin: [i32; 3],
    pub size: [i32; 3],
    pub palette: Vec<String>,
    /// Packed non-air blocks: `(dx, dy, dz, palette_index)` relative to `origin`.
    pub blocks: Vec<[i32; 4]>,
    pub meta_json: String,
}

#[inline]
fn is_air_name(name: &str) -> bool {
    matches!(
        name,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air" | "air"
    )
}

#[inline]
fn read_i32_le(data: &[u8], cursor: &mut usize) -> Result<i32, String> {
    let end = cursor
        .checked_add(4)
        .ok_or_else(|| "NBG1 offset overflow".to_string())?;
    if end > data.len() {
        return Err("NBG1 truncated while reading i32".into());
    }
    let v = i32::from_le_bytes(data[*cursor..end].try_into().unwrap());
    *cursor = end;
    Ok(v)
}

#[inline]
fn read_u32_le(data: &[u8], cursor: &mut usize) -> Result<u32, String> {
    let end = cursor
        .checked_add(4)
        .ok_or_else(|| "NBG1 offset overflow".to_string())?;
    if end > data.len() {
        return Err("NBG1 truncated while reading u32".into());
    }
    let v = u32::from_le_bytes(data[*cursor..end].try_into().unwrap());
    *cursor = end;
    Ok(v)
}

#[inline]
fn read_u16_le(data: &[u8], cursor: &mut usize) -> Result<u16, String> {
    let end = cursor
        .checked_add(2)
        .ok_or_else(|| "NBG1 offset overflow".to_string())?;
    if end > data.len() {
        return Err("NBG1 truncated while reading u16".into());
    }
    let v = u16::from_le_bytes(data[*cursor..end].try_into().unwrap());
    *cursor = end;
    Ok(v)
}

pub fn encode_nbg1(grid: &Nbg1Grid) -> Result<Vec<u8>, String> {
    let mut palette_bytes = 0usize;
    for entry in &grid.palette {
        if entry.len() > u16::MAX as usize {
            return Err(format!("NBG1 palette entry exceeds {} bytes", u16::MAX));
        }
        palette_bytes += 2 + entry.len();
    }
    let meta_bytes = grid.meta_json.as_bytes();
    if meta_bytes.len() > u32::MAX as usize {
        return Err("NBG1 metaJson exceeds u32::MAX bytes".into());
    }
    let total = NBG1_HEADER_BYTES
        .checked_add(palette_bytes)
        .and_then(|n| n.checked_add(4))
        .and_then(|n| n.checked_add(grid.blocks.len().checked_mul(16)?))
        .and_then(|n| n.checked_add(4))
        .and_then(|n| n.checked_add(meta_bytes.len()))
        .ok_or_else(|| "NBG1 buffer size overflow".to_string())?;

    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(NBG1_MAGIC);
    for v in grid.origin {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for v in grid.size {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let pal_len = u32::try_from(grid.palette.len()).map_err(|_| "NBG1 palette overflow")?;
    out.extend_from_slice(&pal_len.to_le_bytes());
    for entry in &grid.palette {
        out.extend_from_slice(&(entry.len() as u16).to_le_bytes());
        out.extend_from_slice(entry.as_bytes());
    }
    let block_count = u32::try_from(grid.blocks.len()).map_err(|_| "NBG1 block count overflow")?;
    out.extend_from_slice(&block_count.to_le_bytes());
    for b in &grid.blocks {
        out.extend_from_slice(&b[0].to_le_bytes());
        out.extend_from_slice(&b[1].to_le_bytes());
        out.extend_from_slice(&b[2].to_le_bytes());
        out.extend_from_slice(&(b[3] as u32).to_le_bytes());
    }
    out.extend_from_slice(&(meta_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(meta_bytes);
    Ok(out)
}

pub fn decode_nbg1(data: &[u8]) -> Result<Nbg1Grid, String> {
    if data.len() < NBG1_HEADER_BYTES {
        return Err(format!("NBG1 payload too short: {} bytes", data.len()));
    }
    if &data[0..4] != NBG1_MAGIC {
        return Err("Invalid NBG1 magic header".into());
    }
    let mut cursor = 4usize;
    let origin = [
        read_i32_le(data, &mut cursor)?,
        read_i32_le(data, &mut cursor)?,
        read_i32_le(data, &mut cursor)?,
    ];
    let size = [
        read_i32_le(data, &mut cursor)?,
        read_i32_le(data, &mut cursor)?,
        read_i32_le(data, &mut cursor)?,
    ];
    for (axis, &dim) in size.iter().enumerate() {
        if dim < 0 || (dim as i64) > MAX_NBG1_AXIS {
            return Err(format!(
                "NBG1 size[{axis}]={dim} out of allowed range 0..={MAX_NBG1_AXIS}"
            ));
        }
        if dim > 0 && origin[axis].checked_add(dim - 1).is_none() {
            return Err(format!(
                "NBG1 origin[{axis}]={} + size[{axis}]={dim} overflows i32",
                origin[axis]
            ));
        }
    }
    let header_vol = (size[0] as u64)
        .checked_mul(size[1] as u64)
        .and_then(|v| v.checked_mul(size[2] as u64))
        .ok_or_else(|| "NBG1 header volume overflow".to_string())?;
    if header_vol > MAX_NBG1_VOLUME {
        return Err(format!(
            "NBG1 header volume {header_vol} exceeds limit {MAX_NBG1_VOLUME}"
        ));
    }
    let pal_len = read_u32_le(data, &mut cursor)? as usize;
    if pal_len > MAX_NBG1_PALETTE {
        return Err(format!(
            "NBG1 palette length {pal_len} exceeds limit {MAX_NBG1_PALETTE}"
        ));
    }
    // Each palette entry requires at least 2 bytes for its u16 string length.
    let min_pal_bytes = pal_len
        .checked_mul(2)
        .ok_or_else(|| "NBG1 palette byte size overflow".to_string())?;
    if cursor
        .checked_add(min_pal_bytes)
        .is_none_or(|end| end > data.len())
    {
        return Err(format!(
            "NBG1 palette length {pal_len} exceeds remaining payload bytes ({})",
            data.len() - cursor
        ));
    }
    let mut palette = Vec::with_capacity(pal_len);
    for _ in 0..pal_len {
        let len = read_u16_le(data, &mut cursor)? as usize;
        let end = cursor
            .checked_add(len)
            .ok_or_else(|| "NBG1 palette offset overflow".to_string())?;
        if end > data.len() {
            return Err("NBG1 truncated inside palette entry".into());
        }
        let s = std::str::from_utf8(&data[cursor..end])
            .map_err(|e| format!("NBG1 invalid UTF-8 palette entry: {e}"))?;
        palette.push(s.to_string());
        cursor = end;
    }
    let block_count = read_u32_le(data, &mut cursor)? as usize;
    if block_count > MAX_NBG1_BLOCKS {
        return Err(format!(
            "NBG1 block count {block_count} exceeds limit {MAX_NBG1_BLOCKS}"
        ));
    }
    let blocks_bytes = block_count
        .checked_mul(16)
        .ok_or_else(|| "NBG1 block table size overflow".to_string())?;
    if cursor
        .checked_add(blocks_bytes)
        .is_none_or(|end| end > data.len())
    {
        return Err("NBG1 truncated inside block array".into());
    }
    let mut blocks = Vec::with_capacity(block_count);
    for _ in 0..block_count {
        let dx = read_i32_le(data, &mut cursor)?;
        let dy = read_i32_le(data, &mut cursor)?;
        let dz = read_i32_le(data, &mut cursor)?;
        let pal_idx = read_u32_le(data, &mut cursor)?;
        if pal_idx as usize >= palette.len() {
            return Err(format!(
                "NBG1 block palette index {pal_idx} out of bounds (len {})",
                palette.len()
            ));
        }
        blocks.push([dx, dy, dz, pal_idx as i32]);
    }
    let meta_len = read_u32_le(data, &mut cursor)? as usize;
    let meta_end = cursor
        .checked_add(meta_len)
        .ok_or_else(|| "NBG1 meta offset overflow".to_string())?;
    if meta_end > data.len() {
        return Err("NBG1 truncated inside metaJson".into());
    }
    let meta_json = std::str::from_utf8(&data[cursor..meta_end])
        .map_err(|e| format!("NBG1 invalid UTF-8 metaJson: {e}"))?
        .to_string();
    Ok(Nbg1Grid {
        origin,
        size,
        palette,
        blocks,
        meta_json,
    })
}

fn grid_from_schematic(schem: &UniversalSchematic) -> (Nbg1Grid, usize) {
    let mut palette: Vec<String> = Vec::new();
    let mut pal_map: HashMap<String, u32> = HashMap::new();
    let mut raw: Vec<(i32, i32, i32, u32)> = Vec::new();
    let mut min = [i32::MAX; 3];
    let mut max = [i32::MIN; 3];

    for (bp, bs) in schem.iter_blocks() {
        if is_air_name(bs.get_name()) {
            continue;
        }
        let state_str = bs.to_string();
        let idx = if let Some(&i) = pal_map.get(&state_str) {
            i
        } else {
            let i = palette.len() as u32;
            pal_map.insert(state_str.clone(), i);
            palette.push(state_str);
            i
        };
        min[0] = min[0].min(bp.x);
        min[1] = min[1].min(bp.y);
        min[2] = min[2].min(bp.z);
        max[0] = max[0].max(bp.x);
        max[1] = max[1].max(bp.y);
        max[2] = max[2].max(bp.z);
        raw.push((bp.x, bp.y, bp.z, idx));
    }

    if raw.is_empty() {
        return (
            Nbg1Grid {
                origin: [0, 0, 0],
                size: [0, 0, 0],
                palette: Vec::new(),
                blocks: Vec::new(),
                meta_json: "{}".to_string(),
            },
            0,
        );
    }

    let size = [
        max[0] - min[0] + 1,
        max[1] - min[1] + 1,
        max[2] - min[2] + 1,
    ];
    let blocks: Vec<[i32; 4]> = raw
        .into_iter()
        .map(|(x, y, z, idx)| [x - min[0], y - min[1], z - min[2], idx as i32])
        .collect();
    let count = blocks.len();
    (
        Nbg1Grid {
            origin: min,
            size,
            palette,
            blocks,
            meta_json: "{}".to_string(),
        },
        count,
    )
}

fn encode_schematic_with_meta(
    schem: &UniversalSchematic,
    mut meta: Value,
) -> Result<Vec<u8>, String> {
    let (mut grid, count) = grid_from_schematic(schem);
    if let Some(obj) = meta.as_object_mut() {
        obj.entry("blocks").or_insert_with(|| json!(count));
        obj.entry("size").or_insert_with(|| json!(grid.size));
        obj.entry("paletteCount")
            .or_insert_with(|| json!(grid.palette.len()));
    }
    grid.meta_json = serde_json::to_string(&meta).unwrap_or_else(|_| "{}".to_string());
    encode_nbg1(&grid)
}

fn schematic_from_nbg1_bytes(data: &[u8], name: &str) -> Result<UniversalSchematic, String> {
    let grid = decode_nbg1(data)?;
    schematic_from_grid(&grid, name)
}

fn schematic_from_grid(grid: &Nbg1Grid, name: &str) -> Result<UniversalSchematic, String> {
    let mut schem = UniversalSchematic::new(name.to_string());
    if grid.blocks.is_empty() {
        return Ok(schem);
    }
    if grid.blocks.len() > MAX_NBG1_BLOCKS {
        return Err(format!(
            "Grid block count {} exceeds limit {MAX_NBG1_BLOCKS}",
            grid.blocks.len()
        ));
    }
    let mut min = [i32::MAX; 3];
    let mut max = [i32::MIN; 3];
    for b in &grid.blocks {
        let x = grid.origin[0]
            .checked_add(b[0])
            .ok_or_else(|| "Grid block X coordinate overflows i32".to_string())?;
        let y = grid.origin[1]
            .checked_add(b[1])
            .ok_or_else(|| "Grid block Y coordinate overflows i32".to_string())?;
        let z = grid.origin[2]
            .checked_add(b[2])
            .ok_or_else(|| "Grid block Z coordinate overflows i32".to_string())?;
        min[0] = min[0].min(x);
        min[1] = min[1].min(y);
        min[2] = min[2].min(z);
        max[0] = max[0].max(x);
        max[1] = max[1].max(y);
        max[2] = max[2].max(z);
    }
    let span_x = (max[0] as i64) - (min[0] as i64) + 1;
    let span_y = (max[1] as i64) - (min[1] as i64) + 1;
    let span_z = (max[2] as i64) - (min[2] as i64) + 1;
    if span_x > MAX_NBG1_AXIS || span_y > MAX_NBG1_AXIS || span_z > MAX_NBG1_AXIS {
        return Err(format!(
            "Grid bounding extent ({span_x}x{span_y}x{span_z}) exceeds max axis limit {MAX_NBG1_AXIS}"
        ));
    }
    let vol = (span_x as u64)
        .checked_mul(span_y as u64)
        .and_then(|v| v.checked_mul(span_z as u64))
        .ok_or_else(|| "Grid bounding volume overflows u64".to_string())?;
    if vol > MAX_NBG1_VOLUME {
        return Err(format!(
            "Grid bounding volume {vol} ({span_x}x{span_y}x{span_z}) exceeds limit {MAX_NBG1_VOLUME}"
        ));
    }
    let sparse_cap = (grid.blocks.len() as u64).saturating_mul(MAX_SPARSE_VOXELS_PER_BLOCK);
    if vol > SPARSE_VOLUME_GUARD_THRESHOLD && vol > sparse_cap {
        return Err(format!(
            "Grid bounding volume {vol} ({span_x}x{span_y}x{span_z}) is too sparse for {} block(s) (max {sparse_cap})",
            grid.blocks.len()
        ));
    }
    schem.ensure_bounds((min[0], min[1], min[2]), (max[0], max[1], max[2]));
    let parsed: Vec<BlockState> = grid
        .palette
        .iter()
        .map(|s| BlockState::from_block_string(s).unwrap_or_else(|_| BlockState::new(s.as_str())))
        .collect();
    for b in &grid.blocks {
        let x = grid.origin[0] + b[0];
        let y = grid.origin[1] + b[1];
        let z = grid.origin[2] + b[2];
        if let Some(bs) = parsed.get(b[3] as usize) {
            schem.set_block(x, y, z, bs);
        }
    }
    Ok(schem)
}

// ============================================================================
// Common Parsing Helpers
// ============================================================================

fn normalize_block_id(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("minecraft:{trimmed}")
    }
}

fn parse_block_state_flexible(s: &str) -> Result<BlockState, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err("empty block string".into());
    }
    let normalized = if let Some((id, rest)) = trimmed.split_once('[') {
        format!("{}[{rest}", normalize_block_id(id))
    } else {
        normalize_block_id(trimmed)
    };
    BlockState::from_block_string(&normalized)
        .map_err(|e| format!("invalid block {trimmed:?}: {e}"))
}

fn resolve_export_format(format: &str, path_hint: Option<&str>) -> String {
    let raw = if !format.trim().is_empty() {
        format.trim().to_ascii_lowercase()
    } else if let Some(p) = path_hint {
        Path::new(p)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("schem")
            .to_ascii_lowercase()
    } else {
        "schem".to_string()
    };
    match raw.trim_start_matches('.') {
        "schem" | "sponge" | "schematic" => "schematic".to_string(),
        "litematic" | "litematica" => "litematic".to_string(),
        "nbt" | "structure" | "structure_nbt" => "structure_nbt".to_string(),
        "snbt" | "structure_snbt" => "structure_snbt".to_string(),
        "mcstructure" | "bedrock" => "mcstructure".to_string(),
        "nusn" | "snapshot" => "snapshot".to_string(),
        other => other.to_string(),
    }
}

fn resolve_palette(spec: &str) -> Result<BlockPalette, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok(BlockPalette::new_solid());
    }
    if trimmed.contains(',') {
        let ids: Vec<String> = trimmed
            .split(',')
            .map(normalize_block_id)
            .filter(|s| !s.is_empty())
            .collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        let pal = BlockPalette::from_block_ids(refs);
        if pal.is_empty() {
            return Err(format!(
                "Custom palette {trimmed:?} contains no blocks with measured colors"
            ));
        }
        return Ok(pal);
    }
    palette_by_name(&trimmed.to_ascii_lowercase())
}

fn resolve_color_spec(spec: &str) -> Result<[u8; 3], String> {
    let trimmed = spec.trim();
    if trimmed.starts_with('#')
        || (trimmed.len() == 6 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return ColorSpaceConverter::hex_to_rgb(trimmed)
            .map_err(|e| format!("Invalid hex color {trimmed:?}: {e}"));
    }
    let id = normalize_block_id(trimmed);
    let facts = get_block(&id).ok_or_else(|| format!("Unknown block {id:?}"))?;
    let color = facts
        .extras
        .color
        .as_ref()
        .ok_or_else(|| format!("Block {id:?} has no measured texture color"))?;
    Ok(color.rgb)
}

fn json_i32(v: &Value, field: &str, axis: usize) -> Result<i32, String> {
    v.as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| format!("{field}[{axis}] must be a 32-bit integer"))
}

fn parse_p3_i32(v: &Value, field: &str) -> Result<(i32, i32, i32), String> {
    let arr = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{field} must be [x,y,z]"))?;
    Ok((
        json_i32(&arr[0], field, 0)?,
        json_i32(&arr[1], field, 1)?,
        json_i32(&arr[2], field, 2)?,
    ))
}

fn parse_f3(v: &Value, field: &str) -> Result<(f64, f64, f64), String> {
    let arr = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{field} must be [x,y,z]"))?;
    Ok((
        arr[0].as_f64().ok_or_else(|| format!("{field}[0] must be numeric"))?,
        arr[1].as_f64().ok_or_else(|| format!("{field}[1] must be numeric"))?,
        arr[2].as_f64().ok_or_else(|| format!("{field}[2] must be numeric"))?,
    ))
}

fn parse_rgb_u8(v: &Value, field: &str) -> Result<(u8, u8, u8), String> {
    if let Some(s) = v.as_str() {
        let [r, g, b] = resolve_color_spec(s)?;
        return Ok((r, g, b));
    }
    let arr = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{field} must be [r,g,b] or hex/block string"))?;
    Ok((
        arr[0].as_u64().ok_or("r must be 0..=255")?.min(255) as u8,
        arr[1].as_u64().ok_or("g must be 0..=255")?.min(255) as u8,
        arr[2].as_u64().ok_or("b must be 0..=255")?.min(255) as u8,
    ))
}

// ============================================================================
// Pillar 1: Universal Schematic I/O & Normalization
// ============================================================================

pub fn load_schematic_bytes(raw_bytes: &[u8], filename: &str) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    let mgr_arc = get_manager();
    let mgr = mgr_arc.lock().map_err(|_| "format manager lock poisoned".to_string())?;
    let detected = mgr
        .detect_format(raw_bytes)
        .unwrap_or_else(|| "unknown".to_string());
    let schem = mgr
        .read(raw_bytes)
        .map_err(|e| format!("Failed to read schematic {filename:?} (detected {detected}): {e}"))?;
    let name = schem
        .metadata
        .name
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            Path::new(filename)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("schematic")
                .to_string()
        });
    encode_schematic_with_meta(
        &schem,
        json!({
            "format": detected,
            "name": name,
            "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        }),
    )
}

pub fn load_schematic_path(path: &str) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Failed to read {path:?}: {e}"))?;
    load_schematic_bytes(&bytes, path)
}

pub fn export_schematic_bytes(grid_bytes: &[u8], format: &str) -> Result<Vec<u8>, String> {
    let resolved = resolve_export_format(format, None);
    let schem = schematic_from_nbg1_bytes(grid_bytes, "export")?;
    let mgr_arc = get_manager();
    let mgr = mgr_arc.lock().map_err(|_| "format manager lock poisoned".to_string())?;
    mgr.write(&resolved, &schem, None)
        .map_err(|e| format!("Failed to export format {resolved:?}: {e}"))
}

pub fn save_schematic_path(grid_bytes: &[u8], path: &str, format: &str) -> Result<String, String> {
    let resolved = resolve_export_format(format, Some(path));
    let grid = decode_nbg1(grid_bytes)?;
    let block_count = grid.blocks.len();
    let schem = schematic_from_grid(
        &grid,
        Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("export"),
    )?;
    let mgr_arc = get_manager();
    let mgr = mgr_arc.lock().map_err(|_| "format manager lock poisoned".to_string())?;
    let bytes = mgr
        .write(&resolved, &schem, None)
        .map_err(|e| format!("Failed to export format {resolved:?}: {e}"))?;
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create parent dir {parent:?}: {e}"))?;
        }
    }
    std::fs::write(path, &bytes).map_err(|e| format!("Failed to write {path:?}: {e}"))?;
    Ok(json!({
        "path": path,
        "format": resolved,
        "bytes": bytes.len(),
        "blocks": block_count,
    })
    .to_string())
}

pub fn normalize_grid(grid_bytes: &[u8], preset: &str) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    let mut schem = schematic_from_nbg1_bytes(grid_bytes, "normalized")?;
    let plan = match preset.trim().to_ascii_lowercase().as_str() {
        "" | "canonical" => TransformPlan::canonical(),
        "registry_safe" | "registry-safe" | "registry-safe-v1" => TransformPlan::registry_safe(),
        other => {
            return Err(format!(
                "Unknown normalize preset {other:?} (expected canonical or registry_safe)"
            ))
        }
    };
    let report = plan
        .apply(&mut schem)
        .map_err(|e| format!("Normalize failed: {e}"))?;
    let report_val = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
    encode_schematic_with_meta(
        &schem,
        json!({
            "preset": plan.name,
            "report": report_val,
            "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        }),
    )
}

// ============================================================================
// Pillar 2: SDF, Math Fields, Curves & Procedural Shapes
// ============================================================================

fn parse_sdf_channel(v: &Value) -> Result<Channel, String> {
    if let Some(s) = v.as_str() {
        return match s.to_ascii_lowercase().as_str() {
            "x" | "world_x" => Ok(Channel::WorldX),
            "y" | "world_y" => Ok(Channel::WorldY),
            "z" | "world_z" => Ok(Channel::WorldZ),
            "distance" | "dist" | "d" => Ok(Channel::Distance),
            "depth" | "depth_below_surface" => Ok(Channel::DepthBelowSurface),
            "slope" => Ok(Channel::Slope),
            "normal_y" | "ny" => Ok(Channel::NormalY),
            "curvature" | "curv" => Ok(Channel::Curvature),
            other => Err(format!("unknown SDF channel {other:?}")),
        };
    }
    if let Some(expr) = v.get("expr").and_then(Value::as_str) {
        let f = Field::expr(expr).map_err(|e| format!("channel field expr error: {e}"))?;
        return Ok(Channel::Field(f));
    }
    Err("channel must be a string (y|slope|depth|curvature|distance|x|z) or { expr }".into())
}

fn parse_sdf_leaf_material(v: &Value) -> Result<Material, String> {
    if let Some(s) = v.as_str() {
        return Ok(Material::Solid(parse_block_state_flexible(s)?));
    }
    if let Some(b) = v.get("block").and_then(Value::as_str) {
        return Ok(Material::Solid(parse_block_state_flexible(b)?));
    }
    if let Some(hex) = v.get("color").and_then(Value::as_str) {
        let [r, g, b] = resolve_color_spec(hex)?;
        let pal_name = v
            .get("palette")
            .and_then(Value::as_str)
            .unwrap_or("solid");
        let pal = resolve_palette(pal_name)?;
        let nearest = pal
            .find_closest(&ExtendedColorData::from_rgb(r, g, b))
            .ok_or_else(|| format!("Palette {pal_name:?} has no matching block for {hex:?}"))?;
        return Ok(Material::Solid(BlockState::new(nearest.as_str())));
    }
    if let Some(arr) = v.get("weighted").and_then(Value::as_array) {
        let mut entries = Vec::with_capacity(arr.len());
        let mut total = 0.0f32;
        for item in arr {
            let (b, w) = if let Some(s) = item.as_str() {
                (s, 1.0f32)
            } else {
                let s = item
                    .get("block")
                    .and_then(Value::as_str)
                    .ok_or("weighted entry requires `block`")?;
                let w = item.get("weight").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                (s, w)
            };
            if w <= 0.0 || !w.is_finite() {
                return Err("weighted entry weight must be > 0".into());
            }
            entries.push((parse_block_state_flexible(b)?, w));
            total += w;
        }
        if entries.is_empty() {
            return Err("weighted material requires at least one entry".into());
        }
        let seed = v.get("seed").and_then(Value::as_i64).unwrap_or(1) as i32;
        return Ok(Material::Weighted {
            entries,
            total_weight: total,
            seed,
        });
    }
    if let Some(ramp) = v.get("ramp") {
        let ch = match ramp.get("channel") {
            Some(c) => parse_sdf_channel(c)?,
            None => Channel::WorldY,
        };
        let lo = ramp.get("lo").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        let hi = ramp.get("hi").and_then(Value::as_f64).unwrap_or(1.0) as f32;
        let dither = ramp.get("dither").and_then(Value::as_bool).unwrap_or(true);
        let blks_arr = ramp
            .get("blocks")
            .and_then(Value::as_array)
            .ok_or("ramp requires `blocks` string array")?;
        let mut blocks = Vec::with_capacity(blks_arr.len());
        for b in blks_arr {
            let s = b.as_str().ok_or("ramp.blocks entries must be strings")?;
            blocks.push(parse_block_state_flexible(s)?);
        }
        if blocks.is_empty() {
            return Err("ramp.blocks cannot be empty".into());
        }
        return Ok(Material::ChannelRamp {
            channel: ch,
            lo,
            hi,
            blocks,
            dither,
        });
    }
    Err("material must be a block string or object with `block`, `weighted`, `ramp`, or `layers`".into())
}

fn parse_sdf_condition(obj: &Value) -> Result<Condition, String> {
    let mut conds: Vec<Condition> = Vec::new();
    let f32_opt = |k: &str| obj.get(k).and_then(Value::as_f64).map(|x| x as f32);
    let i32_opt = |k: &str| obj.get(k).and_then(Value::as_i64).map(|x| x as i32);

    if f32_opt("min_y").is_some() || f32_opt("max_y").is_some() {
        conds.push(Condition::y_range(f32_opt("min_y"), f32_opt("max_y")));
    }
    if i32_opt("min_depth").is_some() || i32_opt("max_depth").is_some() {
        conds.push(Condition::depth_below_surface(
            i32_opt("min_depth"),
            i32_opt("max_depth"),
        ));
    }
    if f32_opt("min_slope").is_some() || f32_opt("max_slope").is_some() {
        conds.push(Condition::slope_range(
            f32_opt("min_slope"),
            f32_opt("max_slope"),
        ));
    }
    if f32_opt("min_curvature").is_some() || f32_opt("max_curvature").is_some() {
        conds.push(Condition::curvature_range(
            f32_opt("min_curvature"),
            f32_opt("max_curvature"),
        ));
    }
    if f32_opt("min_distance").is_some() || f32_opt("max_distance").is_some() {
        conds.push(Condition::distance_range(
            f32_opt("min_distance"),
            f32_opt("max_distance"),
        ));
    }
    if obj.get("exposed_top").and_then(Value::as_bool) == Some(true) {
        conds.push(Condition::exposed_face(face_mask::TOP, true));
    }
    if obj.get("exposed_bottom").and_then(Value::as_bool) == Some(true) {
        conds.push(Condition::exposed_face(face_mask::BOTTOM, true));
    }
    if obj.get("exposed_side").and_then(Value::as_bool) == Some(true) {
        conds.push(Condition::exposed_face(face_mask::SIDE, false));
    }
    if let Some(expr) = obj.get("field_expr").and_then(Value::as_str) {
        let f = Field::expr(expr).map_err(|e| format!("layer field_expr error: {e}"))?;
        conds.push(Condition::field_range(
            f,
            f32_opt("field_min"),
            f32_opt("field_max"),
        ));
    }
    if let Some(prob) = f32_opt("chance") {
        let seed = i32_opt("seed").unwrap_or(17);
        conds.push(Condition::chance(prob, seed).map_err(|e| format!("invalid chance: {e}"))?);
    }

    Ok(match conds.len() {
        0 => Condition::Always,
        1 => conds.into_iter().next().unwrap(),
        _ => Condition::And(conds),
    })
}

fn parse_sdf_material(raw: &str, bounds: SampleBounds) -> Result<Material, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Material::Solid(BlockState::new("minecraft:stone")));
    }
    if trimmed.starts_with('{') || trimmed.starts_with('"') {
        let v: Value =
            serde_json::from_str(trimmed).map_err(|e| format!("Invalid material JSON: {e}"))?;
        if let Some(layers_arr) = v.get("layers").and_then(Value::as_array) {
            let mut layers = Vec::with_capacity(layers_arr.len());
            for l in layers_arr {
                layers.push(MaterialLayer {
                    condition: parse_sdf_condition(l)?,
                    material: parse_sdf_leaf_material(l)?,
                });
            }
            let default = match v.get("default") {
                Some(d) => Some(parse_sdf_leaf_material(d)?),
                None => Some(Material::Solid(BlockState::new("minecraft:stone"))),
            };
            return Ok(Material::layered(layers, default));
        }
        return parse_sdf_leaf_material(&v);
    }
    if trimmed.starts_with('#') {
        let [r, g, b] = resolve_color_spec(trimmed)?;
        let pal = BlockPalette::new_solid();
        let nearest = pal
            .find_closest(&ExtendedColorData::from_rgb(r, g, b))
            .ok_or_else(|| format!("No solid block match for color {trimmed:?}"))?;
        return Ok(Material::Solid(BlockState::new(nearest.as_str())));
    }
    if trimmed.contains(',') {
        let blocks: Vec<BlockState> = trimmed
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(parse_block_state_flexible)
            .collect::<Result<_, _>>()?;
        if blocks.is_empty() {
            return Ok(Material::Solid(BlockState::new("minecraft:stone")));
        }
        return Ok(Material::ChannelRamp {
            channel: Channel::WorldY,
            lo: bounds.min[1] as f32,
            hi: bounds.max[1].max(bounds.min[1] + 1) as f32,
            blocks,
            dither: true,
        });
    }
    Ok(Material::Solid(parse_block_state_flexible(trimmed)?))
}

pub fn generate_sdf(
    expr: &str,
    bounds_min_max: Option<&[i32]>,
    material_json: &str,
) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    let trimmed_expr = expr.trim();
    if trimmed_expr.is_empty() {
        return Err("SDF expression must not be empty".into());
    }
    let field = Field::expr(trimmed_expr).map_err(|e| format!("SDF expr error: {e}"))?;
    let bounds = match bounds_min_max {
        Some(b) if b.len() >= 6 => {
            let lo = [b[0], b[1], b[2]];
            let hi = [b[3], b[4], b[5]];
            checked_sample_volume(lo, hi)?;
            SampleBounds::new(lo, hi)?
        }
        Some(b) if !b.is_empty() => {
            return Err(format!(
                "boundsMinMax must be empty/null or 6 ints [minX,minY,minZ,maxX,maxY,maxZ], got {}",
                b.len()
            ));
        }
        _ => auto_bounds(&field)?,
    };
    checked_sample_volume(bounds.min, bounds.max).map_err(|e| {
        format!("{e} (cap is {MAX_SDF_SAMPLE_VOLUME} voxels = 256x256x256)")
    })?;

    let material = parse_sdf_material(material_json, bounds)?;
    let mut pipeline = VoxelPipeline::new(field, material);

    // Optional fluids & scatter if material_json was an object carrying them.
    if material_json.trim_start().starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(material_json) {
            if let Some(fluids) = v.get("fluids").and_then(Value::as_array) {
                for fl in fluids {
                    let blk = fl
                        .get("block")
                        .and_then(Value::as_str)
                        .unwrap_or("minecraft:water");
                    let layer = if let Some(fe) = fl.get("expr").and_then(Value::as_str) {
                        FluidLayer::new(Field::expr(fe).map_err(|e| format!("fluid expr: {e}"))?, blk)
                    } else if let Some(lvl) = fl.get("level").and_then(Value::as_f64) {
                        FluidLayer::level(lvl as f32, blk).map_err(|e| format!("fluid level: {e}"))?
                    } else {
                        continue;
                    };
                    pipeline = pipeline.with_fluid(layer);
                }
            }
            if let Some(scatters) = v.get("scatter").and_then(Value::as_array) {
                for sc in scatters {
                    let face = match sc
                        .get("face")
                        .and_then(Value::as_str)
                        .unwrap_or("top")
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "bottom" | "down" => ScatterFace::Bottom,
                        "north" => ScatterFace::North,
                        "south" => ScatterFace::South,
                        "east" => ScatterFace::East,
                        "west" => ScatterFace::West,
                        _ => ScatterFace::Top,
                    };
                    let density = sc.get("density").and_then(Value::as_f64).unwrap_or(0.25) as f32;
                    let seed = sc.get("seed").and_then(Value::as_i64).unwrap_or(42) as i32;
                    if let Some(arr) = sc.get("blocks").and_then(Value::as_array) {
                        let mut blocks = Vec::with_capacity(arr.len());
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                blocks.push((parse_block_state_flexible(s)?, 1.0));
                            } else if let Some(s) = item.get("block").and_then(Value::as_str) {
                                let w =
                                    item.get("weight").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                                blocks.push((parse_block_state_flexible(s)?, w));
                            }
                        }
                        if !blocks.is_empty() {
                            let mut rule = ScatterRule::new(face, density, blocks, seed)
                                .map_err(|e| format!("scatter rule: {e}"))?;
                            rule.condition = parse_sdf_condition(sc)?;
                            pipeline = pipeline.with_scatter(rule);
                        }
                    }
                }
            }
        }
    }

    let compiled = pipeline
        .compile()
        .map_err(|e| format!("SDF compile error: {e}"))?;
    let mut schem = UniversalSchematic::new("sdf".to_string());
    compiled.apply_to_schematic(&mut schem, bounds);
    encode_schematic_with_meta(
        &schem,
        json!({
            "expr": trimmed_expr,
            "boundsMin": bounds.min,
            "boundsMax": bounds.max,
            "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        }),
    )
}

fn parse_shape_spec(args: &Value) -> Result<(String, ShapeEnum), String> {
    let kind = args
        .get("shape")
        .and_then(Value::as_str)
        .ok_or("missing string `shape` (sphere|cuboid|ellipsoid|cylinder|cone|torus|pyramid|disk|line|bezier)")?
        .to_ascii_lowercase();

    let mut shape = match kind.as_str() {
        "sphere" => {
            let center = args
                .get("center")
                .map(|v| parse_p3_i32(v, "center"))
                .transpose()?
                .unwrap_or((0, 0, 0));
            let radius = args
                .get("radius")
                .and_then(Value::as_f64)
                .ok_or("sphere requires `radius`")?;
            ShapeEnum::Sphere(Sphere::new(center, radius))
        }
        "cuboid" | "box" => {
            let p1 = parse_p3_i32(args.get("min").ok_or("cuboid requires `min`")?, "min")?;
            let p2 = parse_p3_i32(args.get("max").ok_or("cuboid requires `max`")?, "max")?;
            ShapeEnum::Cuboid(Cuboid::new(p1, p2))
        }
        "ellipsoid" => {
            let center = args
                .get("center")
                .map(|v| parse_p3_i32(v, "center"))
                .transpose()?
                .unwrap_or((0, 0, 0));
            let radii = parse_f3(
                args.get("radii")
                    .ok_or("ellipsoid requires `radii` [rx,ry,rz]")?,
                "radii",
            )?;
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
            let radius = args
                .get("radius")
                .and_then(Value::as_f64)
                .ok_or("cylinder requires `radius`")?;
            let height = args
                .get("height")
                .and_then(Value::as_f64)
                .ok_or("cylinder requires `height`")?;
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
            let radius = args
                .get("radius")
                .and_then(Value::as_f64)
                .ok_or("cone requires `radius`")?;
            let height = args
                .get("height")
                .and_then(Value::as_f64)
                .ok_or("cone requires `height`")?;
            ShapeEnum::Cone(Cone::new(apex, axis, radius, height))
        }
        "torus" => {
            let center = args
                .get("center")
                .map(|v| parse_f3(v, "center"))
                .transpose()?
                .unwrap_or((0.0, 0.0, 0.0));
            let major = args
                .get("major_radius")
                .or_else(|| args.get("majorRadius"))
                .and_then(Value::as_f64)
                .ok_or("torus requires `major_radius`")?;
            let minor = args
                .get("minor_radius")
                .or_else(|| args.get("minorRadius"))
                .and_then(Value::as_f64)
                .ok_or("torus requires `minor_radius`")?;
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
            let half = args
                .get("half_size")
                .or_else(|| args.get("halfSize"))
                .and_then(Value::as_f64)
                .unwrap_or(8.0);
            let height = args
                .get("height")
                .and_then(Value::as_f64)
                .ok_or("pyramid requires `height`")?;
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
            let radius = args
                .get("radius")
                .and_then(Value::as_f64)
                .ok_or("disk requires `radius`")?;
            let normal = args
                .get("normal")
                .map(|v| parse_f3(v, "normal"))
                .transpose()?
                .unwrap_or((0.0, 1.0, 0.0));
            let thickness = args
                .get("thickness")
                .and_then(Value::as_f64)
                .unwrap_or(1.0);
            ShapeEnum::Disk(Disk::new(center, radius, normal, thickness))
        }
        "line" => {
            let start = parse_f3(args.get("start").ok_or("line requires `start`")?, "start")?;
            let end = parse_f3(args.get("end").ok_or("line requires `end`")?, "end")?;
            let thickness = args
                .get("thickness")
                .and_then(Value::as_f64)
                .unwrap_or(1.0);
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
            let thickness = args
                .get("thickness")
                .and_then(Value::as_f64)
                .unwrap_or(1.5);
            let resolution = args
                .get("resolution")
                .and_then(Value::as_u64)
                .unwrap_or(64)
                .min(4096) as u32;
            ShapeEnum::BezierCurve(BezierCurve::new(pts, thickness, resolution))
        }
        other => return Err(format!("unknown shape {other:?}")),
    };

    if let Some(t) = args.get("hollow").and_then(Value::as_u64) {
        if t > 0 {
            shape = ShapeEnum::Hollow(Hollow::new(shape, t as u32));
        }
    } else if args.get("hollow").and_then(Value::as_bool) == Some(true) {
        shape = ShapeEnum::Hollow(Hollow::new(shape, 1));
    }
    Ok((kind, shape))
}

fn parse_brush_spec(args: &Value) -> Result<BrushEnum, String> {
    let default_pal = args
        .get("palette")
        .and_then(Value::as_str)
        .unwrap_or("solid");
    if let Some(block) = args.get("block").and_then(Value::as_str) {
        return Ok(BrushEnum::Solid(SolidBrush::new(parse_block_state_flexible(
            block,
        )?)));
    }
    if let Some(brush) = args.get("brush") {
        if let Some(s) = brush.as_str() {
            return Ok(BrushEnum::Solid(SolidBrush::new(parse_block_state_flexible(
                s,
            )?)));
        }
        let kind = brush
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("solid")
            .to_ascii_lowercase();
        let pal_name = brush
            .get("palette")
            .and_then(Value::as_str)
            .unwrap_or(default_pal);
        match kind.as_str() {
            "solid" => {
                let s = brush
                    .get("block")
                    .and_then(Value::as_str)
                    .ok_or("solid brush requires `block`")?;
                return Ok(BrushEnum::Solid(SolidBrush::new(parse_block_state_flexible(
                    s,
                )?)));
            }
            "color" => {
                let (r, g, b) =
                    parse_rgb_u8(brush.get("rgb").or_else(|| brush.get("color")).ok_or("color brush requires `rgb`")?, "rgb")?;
                let pal = Arc::new(resolve_palette(pal_name)?);
                return Ok(BrushEnum::Color(ColorBrush::with_palette(r, g, b, pal)));
            }
            "shaded" => {
                let rgb =
                    parse_rgb_u8(brush.get("rgb").or_else(|| brush.get("color")).ok_or("shaded brush requires `rgb`")?, "rgb")?;
                let light = brush
                    .get("light_dir")
                    .or_else(|| brush.get("lightDir"))
                    .map(|v| parse_f3(v, "light_dir"))
                    .transpose()?
                    .unwrap_or((0.6, 0.8, 0.4));
                let pal = Arc::new(resolve_palette(pal_name)?);
                return Ok(BrushEnum::Shaded(
                    ShadedBrush::new(rgb, light).with_palette(pal),
                ));
            }
            "gradient" => {
                let p1 = parse_p3_i32(brush.get("from").ok_or("gradient brush requires `from`")?, "from")?;
                let p2 = parse_p3_i32(brush.get("to").ok_or("gradient brush requires `to`")?, "to")?;
                let (c1, c2) = if let (Some(a), Some(b)) = (
                    brush.get("from_rgb").or_else(|| brush.get("fromRgb")),
                    brush.get("to_rgb").or_else(|| brush.get("toRgb")),
                ) {
                    (parse_rgb_u8(a, "from_rgb")?, parse_rgb_u8(b, "to_rgb")?)
                } else if let Some(stops) = brush.get("stops").and_then(Value::as_array) {
                    if stops.len() < 2 {
                        return Err("gradient brush `stops` requires at least 2 entries".into());
                    }
                    let first = stops.first().unwrap();
                    let last = stops.last().unwrap();
                    (
                        parse_rgb_u8(first.get("rgb").unwrap_or(first), "stops[0].rgb")?,
                        parse_rgb_u8(last.get("rgb").unwrap_or(last), "stops[-1].rgb")?,
                    )
                } else {
                    return Err("gradient brush requires `from_rgb`/`to_rgb` or `stops`".into());
                };
                let pal = Arc::new(resolve_palette(pal_name)?);
                return Ok(BrushEnum::Linear(
                    LinearGradientBrush::new(p1, c1, p2, c2).with_palette(pal),
                ));
            }
            other => return Err(format!("unknown brush kind {other:?}")),
        }
    }
    Ok(BrushEnum::Solid(SolidBrush::new(BlockState::new(
        "minecraft:stone",
    ))))
}

pub fn generate_shape(spec_json: &str) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    let args: Value =
        serde_json::from_str(spec_json).map_err(|e| format!("Invalid shape spec JSON: {e}"))?;
    check_shape_args(&args)?;
    let (kind, shape) = parse_shape_spec(&args)?;
    check_shape_bounds(&shape)?;
    let brush = parse_brush_spec(&args)?;
    let mut schem = UniversalSchematic::new(format!("shape_{kind}"));
    BuildingTool::new(&mut schem).fill_enum_masked(&shape, &brush, &FillMode::Replace);
    encode_schematic_with_meta(
        &schem,
        json!({
            "shape": kind,
            "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        }),
    )
}

// ============================================================================
// Pillar 3: 3D Mesh Voxelizer & GLB/USDZ Export
// ============================================================================

fn voxelize_model(
    model: MeshModel,
    size: f32,
    palette_name: &str,
    solid_override: &str,
    shell: f32,
    label: &str,
) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    let mut opts = VoxelizeOptions {
        target_size: if size.is_finite() && size > 0.0 {
            size
        } else {
            32.0
        },
        hollow: shell > 0.0,
        ..Default::default()
    };

    let override_trimmed = solid_override.trim();
    let palette = if !override_trimmed.is_empty() {
        let id = normalize_block_id(override_trimmed);
        opts.untextured_block = Some(id.clone());
        if palette_name.trim().is_empty() || palette_name.eq_ignore_ascii_case("override") {
            BlockPalette::from_block_ids([id.as_str()])
        } else {
            resolve_palette(palette_name)?
        }
    } else {
        resolve_palette(palette_name)?
    };

    let schem = model.voxelize_with_options(&opts, &palette, label)?;
    encode_schematic_with_meta(
        &schem,
        json!({
            "source": label,
            "targetSize": opts.target_size,
            "hollow": opts.hollow,
            "palette": palette_name,
            "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        }),
    )
}

pub fn voxelize_mesh_bytes(
    mesh_bytes: &[u8],
    ext: &str,
    size: f32,
    palette: &str,
    solid_override: &str,
    shell: f32,
) -> Result<Vec<u8>, String> {
    let norm_ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let model = match norm_ext.as_str() {
        "obj" => {
            let text = std::str::from_utf8(mesh_bytes)
                .map_err(|e| format!("OBJ file is not valid UTF-8: {e}"))?;
            MeshModel::from_obj_str(text)?
        }
        "glb" | "gltf" | "" => MeshModel::from_glb_bytes(mesh_bytes)?,
        other => {
            return Err(format!(
                "Unsupported mesh format {other:?} (expected glb, gltf, or obj)"
            ))
        }
    };
    voxelize_model(model, size, palette, solid_override, shell, &norm_ext)
}

pub fn voxelize_mesh_path(
    path: &str,
    size: f32,
    palette: &str,
    solid_override: &str,
    shell: f32,
) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Failed to read mesh {path:?}: {e}"))?;
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("glb");
    voxelize_mesh_bytes(&bytes, ext, size, palette, solid_override, shell)
}

pub fn export_mesh_bytes(
    grid_bytes: &[u8],
    format: &str,
    opts_json: &str,
) -> Result<Vec<u8>, String> {
    let schem = schematic_from_nbg1_bytes(grid_bytes, "mesh_export")?;
    let mut cfg = MeshConfig::default();
    if !opts_json.trim().is_empty() {
        let v: Value =
            serde_json::from_str(opts_json).map_err(|e| format!("Invalid mesh opts JSON: {e}"))?;
        if let Some(b) = v
            .get("cullHiddenFaces")
            .or_else(|| v.get("cull_hidden_faces"))
            .and_then(Value::as_bool)
        {
            cfg.cull_hidden_faces = b;
        }
        if let Some(b) = v
            .get("ambientOcclusion")
            .or_else(|| v.get("ambient_occlusion"))
            .and_then(Value::as_bool)
        {
            cfg.ambient_occlusion = b;
        }
        if let Some(f) = v
            .get("aoIntensity")
            .or_else(|| v.get("ao_intensity"))
            .and_then(Value::as_f64)
        {
            cfg.ao_intensity = f as f32;
        }
        if let Some(b) = v.get("biome").and_then(Value::as_str) {
            cfg.biome = Some(b.to_string());
        }
        if let Some(sz) = v
            .get("atlasMaxSize")
            .or_else(|| v.get("atlas_max_size"))
            .and_then(Value::as_u64)
        {
            cfg.atlas_max_size = sz as u32;
        }
        if let Some(b) = v
            .get("cullOccludedBlocks")
            .or_else(|| v.get("cull_occluded_blocks"))
            .and_then(Value::as_bool)
        {
            cfg.cull_occluded_blocks = b;
        }
        if let Some(b) = v
            .get("greedyMeshing")
            .or_else(|| v.get("greedy_meshing"))
            .and_then(Value::as_bool)
        {
            cfg.greedy_meshing = b;
        }
    }
    let pack = ResourcePackSource::builtin_procedural();
    let output = schem
        .to_mesh_or_empty(&pack, &cfg)
        .map_err(|e| format!("Mesh generation failed: {e}"))?;
    match format.trim().trim_start_matches('.').to_ascii_lowercase().as_str() {
        "" | "glb" | "gltf" => output
            .to_glb()
            .map_err(|e| format!("GLB export failed: {e}")),
        "usdz" => output
            .to_usdz()
            .map_err(|e| format!("USDZ export failed: {e}")),
        other => Err(format!(
            "Unsupported mesh export format {other:?} (expected glb or usdz)"
        )),
    }
}

// ============================================================================
// Pillar 4: Blockpedia, OKLab Palettes, Gradients & Selection Recoloring
// ============================================================================

pub fn block_info(block_id: &str) -> Result<String, String> {
    let raw = block_id.trim();
    let base_id = raw.split_once('[').map_or(raw, |(id, _)| id);
    let id = normalize_block_id(base_id);
    let facts = get_block(&id).ok_or_else(|| format!("Unknown block {id:?}"))?;
    let rgb = facts.extras.color.as_ref().map(|c| c.rgb);
    let hex = rgb.map(|[r, g, b]| format!("#{r:02X}{g:02X}{b:02X}"));
    let mut properties = serde_json::Map::new();
    for (k, vals) in facts.properties {
        properties.insert((*k).to_string(), json!(vals));
    }
    let mut default_state = serde_json::Map::new();
    for (k, v) in facts.default_state {
        default_state.insert((*k).to_string(), json!(v));
    }
    Ok(json!({
        "id": facts.id,
        "kind": facts.kind(),
        "transparent": facts.transparent,
        "redstone_conductor": facts.redstone_conductor(),
        "requires_support": facts.requires_support(),
        "emit_light": facts.emit_light,
        "is_full_cube": facts.is_full_cube(),
        "rgb": rgb,
        "hex": hex,
        "tags": facts.tags,
        "properties": properties,
        "default_state": default_state,
    })
    .to_string())
}

pub fn palette_gradient(
    from_spec: &str,
    to_spec: &str,
    steps: usize,
    palette_name: &str,
    distinct_ramp: bool,
) -> Result<String, String> {
    if steps == 0 || steps > MAX_GRADIENT_STEPS {
        return Err(format!(
            "steps must be in 1..={MAX_GRADIENT_STEPS} (got {steps})"
        ));
    }
    let start = resolve_color_spec(from_spec)?;
    let end = resolve_color_spec(to_spec)?;
    let pal = resolve_palette(palette_name)?;
    let ids = if distinct_ramp {
        pal.ramp_ids(
            (start[0], start[1], start[2]),
            (end[0], end[1], end[2]),
            steps,
        )
        .unwrap_or_else(|| {
            pal.gradient_ids(
                (start[0], start[1], start[2]),
                (end[0], end[1], end[2]),
                steps,
            )
        })
    } else {
        pal.gradient_ids(
            (start[0], start[1], start[2]),
            (end[0], end[1], end[2]),
            steps,
        )
    };
    let blocks: Vec<Value> = ids
        .iter()
        .map(|id| {
            let rgb = get_block(id)
                .and_then(|f| f.extras.color.as_ref().map(|c| c.rgb))
                .unwrap_or([128, 128, 128]);
            json!({
                "id": id,
                "rgb": rgb,
                "hex": format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]),
            })
        })
        .collect();
    Ok(json!({
        "palette": if palette_name.trim().is_empty() { "solid" } else { palette_name },
        "steps": blocks.len(),
        "distinctRamp": distinct_ramp,
        "blocks": blocks,
    })
    .to_string())
}

fn is_redstone_or_technical(block_id: &str) -> bool {
    if is_air_name(block_id) {
        return true;
    }
    if let Some(f) = get_block(block_id) {
        if matches!(
            f.kind(),
            "minecraft:redstone_wire"
                | "minecraft:repeater"
                | "minecraft:comparator"
                | "minecraft:redstone_torch"
                | "minecraft:redstone_wall_torch"
                | "minecraft:redstone_lamp"
                | "minecraft:piston"
                | "minecraft:sticky_piston"
                | "minecraft:piston_head"
                | "minecraft:moving_piston"
                | "minecraft:observer"
                | "minecraft:lever"
                | "minecraft:button"
                | "minecraft:pressure_plate"
                | "minecraft:hopper"
                | "minecraft:dropper"
                | "minecraft:dispenser"
                | "minecraft:target"
                | "minecraft:liquid"
                | "minecraft:fire"
                | "minecraft:nether_portal"
                | "minecraft:end_portal"
        ) {
            return true;
        }
    }
    let short = block_id.strip_prefix("minecraft:").unwrap_or(block_id);
    matches!(
        short,
        "redstone_wire"
            | "repeater"
            | "comparator"
            | "redstone_torch"
            | "redstone_wall_torch"
            | "redstone_block"
            | "redstone_lamp"
            | "piston"
            | "sticky_piston"
            | "piston_head"
            | "moving_piston"
            | "observer"
            | "lever"
            | "hopper"
            | "dropper"
            | "dispenser"
            | "crafter"
            | "daylight_detector"
            | "target"
            | "slime_block"
            | "honey_block"
    )
}

pub fn recolor_grid(
    grid_bytes: &[u8],
    target_palette: &str,
    mode: &str,
) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    let mut grid = decode_nbg1(grid_bytes)?;
    let pal = resolve_palette(target_palette)?;
    let mode_trimmed = mode.trim();
    let mode_lower = mode_trimmed.to_ascii_lowercase();
    let remap_all = mode_lower == "all";
    let tint: Option<(ExtendedColorData, f32)> = if let Some(rest) = mode_lower.strip_prefix("tint:")
    {
        let (hex_part, strength) = match rest.split_once(':') {
            Some((h, s)) => (h, s.parse::<f32>().unwrap_or(0.5).clamp(0.0, 1.0)),
            None => (rest, 0.5),
        };
        let [r, g, b] = ColorSpaceConverter::hex_to_rgb(hex_part)
            .map_err(|e| format!("Invalid tint color {hex_part:?}: {e}"))?;
        Some((ExtendedColorData::from_rgb(r, g, b), strength))
    } else {
        None
    };

    // O(unique_palette_size) OKLab remapping cache.
    let mut cache: HashMap<String, Option<String>> = HashMap::new();
    let mut entry_changed: Vec<bool> = Vec::with_capacity(grid.palette.len());
    let mut unique_mappings: usize = 0;

    for entry in &mut grid.palette {
        let base_id = entry.split_once('[').map_or(entry.as_str(), |(id, _)| id);
        let mapped = cache
            .entry(base_id.to_string())
            .or_insert_with(|| {
                if !remap_all && is_redstone_or_technical(base_id) {
                    return None;
                }
                let facts = get_block(base_id)?;
                let mut color = facts.extras.color.as_ref()?.to_extended();
                if let Some((tint_color, strength)) = tint {
                    color.oklab = [
                        color.oklab[0] + (tint_color.oklab[0] - color.oklab[0]) * strength,
                        color.oklab[1] + (tint_color.oklab[1] - color.oklab[1]) * strength,
                        color.oklab[2] + (tint_color.oklab[2] - color.oklab[2]) * strength,
                    ];
                }
                pal.find_closest(&color)
            })
            .clone();

        if let Some(new_id) = mapped {
            if new_id != *entry {
                *entry = new_id;
                entry_changed.push(true);
                unique_mappings += 1;
            } else {
                entry_changed.push(false);
            }
        } else {
            entry_changed.push(false);
        }
    }

    let mut remapped_blocks = 0usize;
    let mut unchanged_blocks = 0usize;
    for b in &grid.blocks {
        if entry_changed.get(b[3] as usize).copied().unwrap_or(false) {
            remapped_blocks += 1;
        } else {
            unchanged_blocks += 1;
        }
    }

    // Deduplicate palette after remapping so downstream callers get a tight palette.
    let mut dedup_map: HashMap<String, i32> = HashMap::new();
    let mut new_palette: Vec<String> = Vec::new();
    let mut remap_idx: Vec<i32> = Vec::with_capacity(grid.palette.len());
    for entry in grid.palette.drain(..) {
        let idx = if let Some(&existing) = dedup_map.get(&entry) {
            existing
        } else {
            let i = new_palette.len() as i32;
            dedup_map.insert(entry.clone(), i);
            new_palette.push(entry);
            i
        };
        remap_idx.push(idx);
    }
    for b in &mut grid.blocks {
        b[3] = remap_idx[b[3] as usize];
    }
    grid.palette = new_palette;

    grid.meta_json = json!({
        "remappedBlocks": remapped_blocks,
        "unchangedBlocks": unchanged_blocks,
        "uniqueMappings": unique_mappings,
        "paletteCount": grid.palette.len(),
        "targetPalette": target_palette,
        "mode": mode_trimmed,
        "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
    })
    .to_string();
    encode_nbg1(&grid)
}

// ============================================================================
// Pillar 5: Auto-Stack, Diff & Structural Analysis
// ============================================================================

fn current_units_for_structure(st: &Structure) -> Vec<usize> {
    st.vectors
        .iter()
        .map(|v| {
            let n2 = (v[0] as i64) * (v[0] as i64)
                + (v[1] as i64) * (v[1] as i64)
                + (v[2] as i64) * (v[2] as i64);
            if n2 == 0 {
                return 1;
            }
            if let Some(ax) = (0..3).find(|&i| v[i] != 0 && v[(i + 1) % 3] == 0 && v[(i + 2) % 3] == 0) {
                let span = (st.region_max[ax] - st.region_min[ax] + 1).max(1);
                ((span + v[ax].abs() - 1) / v[ax].abs()).max(1) as usize
            } else {
                let span = [
                    (st.region_max[0] - st.region_min[0]) as i64,
                    (st.region_max[1] - st.region_min[1]) as i64,
                    (st.region_max[2] - st.region_min[2]) as i64,
                ];
                let dot = span[0] * v[0].abs() as i64
                    + span[1] * v[1].abs() as i64
                    + span[2] * v[2].abs() as i64;
                ((dot / n2) + 1).max(1) as usize
            }
        })
        .collect()
}

pub fn detect_autostack(grid_bytes: &[u8]) -> Result<String, String> {
    let t0 = Instant::now();
    let grid = decode_nbg1(grid_bytes)?;
    let block_count = grid.blocks.len();
    let schem = schematic_from_grid(&grid, "autostack")?;
    let structures = detect_structures(&schem);
    let out: Vec<Value> = structures
        .iter()
        .enumerate()
        .map(|(index, st)| {
            let current_units = current_units_for_structure(st);
            let unit_cell_size = [
                st.cell_max[0] - st.cell_min[0] + 1,
                st.cell_max[1] - st.cell_min[1] + 1,
                st.cell_max[2] - st.cell_min[2] + 1,
            ];
            let structure_json = serde_json::to_string(st).unwrap_or_else(|_| "{}".to_string());
            json!({
                "index": index,
                "mode": st.mode,
                "label": st.label,
                "coverage": st.coverage,
                "vectors": st.vectors,
                "currentUnits": current_units,
                "unitCellSize": unit_cell_size,
                "regionMin": st.region_min,
                "regionMax": st.region_max,
                "cellMin": st.cell_min,
                "cellMax": st.cell_max,
                "structureJson": structure_json,
            })
        })
        .collect();
    Ok(json!({
        "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        "blockCount": block_count,
        "structures": out,
    })
    .to_string())
}

pub fn resize_autostack(
    grid_bytes: &[u8],
    structure_json: &str,
    units: &[i32],
) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    if units.is_empty() || units.iter().any(|&u| u <= 0) {
        return Err("units must contain positive integers".into());
    }
    let units_usize: Vec<usize> = units.iter().map(|&u| u as usize).collect();
    let grid = decode_nbg1(grid_bytes)?;
    let old_blocks = grid.blocks.len();
    let schem = schematic_from_grid(&grid, "autostack_src")?;

    let (chosen_json, st): (String, Structure) = if structure_json.trim().is_empty() {
        let detected = detect_structures(&schem);
        let top = detected
            .into_iter()
            .next()
            .ok_or_else(|| "No repeating structure detected for Auto-Stack".to_string())?;
        let j = serde_json::to_string(&top).map_err(|e| e.to_string())?;
        (j, top)
    } else {
        let parsed: Structure = serde_json::from_str(structure_json)
            .map_err(|e| format!("Invalid structureJson: {e}"))?;
        (structure_json.to_string(), parsed)
    };

    let resized = resize_json(&schem, &chosen_json, &units_usize)?;
    let (mut out_grid, new_blocks) = grid_from_schematic(&resized);
    out_grid.meta_json = json!({
        "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        "oldBlocks": old_blocks,
        "newBlocks": new_blocks,
        "mode": st.mode,
        "units": units_usize,
        "label": st.label,
        "size": out_grid.size,
        "blocks": new_blocks,
        "paletteCount": out_grid.palette.len(),
    })
    .to_string();
    encode_nbg1(&out_grid)
}

pub fn diff_grids(
    grid_a_bytes: &[u8],
    grid_b_bytes: &[u8],
    preset: &str,
    identity: bool,
) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    let schem_a = schematic_from_nbg1_bytes(grid_a_bytes, "diff_a")?;
    let schem_b = schematic_from_nbg1_bytes(grid_b_bytes, "diff_b")?;
    let preset_name = if preset.trim().is_empty() {
        "canonical"
    } else {
        preset.trim()
    };
    let resolved_preset = match preset_name {
        "canonical" => "exact",
        other => other,
    };
    let spec = DiffSpec::from_preset_name(resolved_preset)
        .ok_or_else(|| format!("Unknown diff preset {preset_name:?}"))?;
    let d = if identity {
        diff_identity(&schem_a, &schem_b, &spec)
    } else {
        diff(&schem_a, &schem_b, &spec)
    };

    let mut overlay = UniversalSchematic::new("diff_overlay".to_string());
    let lime = BlockState::new("minecraft:lime_stained_glass");
    let red = BlockState::new("minecraft:red_stained_glass");
    let orange = BlockState::new("minecraft:orange_stained_glass");
    let blue = BlockState::new("minecraft:light_blue_stained_glass");
    for (p, _) in &d.added {
        overlay.set_block(p.0, p.1, p.2, &lime);
    }
    for (p, _) in &d.removed {
        overlay.set_block(p.0, p.1, p.2, &red);
    }
    for (p, _, _) in &d.changed {
        overlay.set_block(p.0, p.1, p.2, &orange);
    }
    for (p, _, _) in &d.swapped {
        overlay.set_block(p.0, p.1, p.2, &blue);
    }

    let mut sample_changes: Vec<Value> = Vec::new();
    for (p, b) in d.added.iter().take(8) {
        sample_changes.push(json!({ "kind": "added", "pos": [p.0, p.1, p.2], "to": b.to_string() }));
    }
    for (p, b) in d.removed.iter().take(8) {
        sample_changes
            .push(json!({ "kind": "removed", "pos": [p.0, p.1, p.2], "from": b.to_string() }));
    }
    for (p, a, b) in d.changed.iter().take(8) {
        sample_changes.push(json!({
            "kind": "changed",
            "pos": [p.0, p.1, p.2],
            "from": a.to_string(),
            "to": b.to_string(),
        }));
    }

    let swaps: Vec<[String; 2]> = d
        .palette_swaps
        .iter()
        .map(|(a, b)| [a.to_string(), b.to_string()])
        .collect();

    encode_schematic_with_meta(
        &overlay,
        json!({
            "distance": d.distance,
            "support": d.support,
            "added": d.added.len(),
            "removed": d.removed.len(),
            "changed": d.changed.len(),
            "swapped": d.swapped.len(),
            "paletteSwaps": swaps,
            "translate": [d.transform.translate.0, d.transform.translate.1, d.transform.translate.2],
            "preset": resolved_preset,
            "identity": identity,
            "sampleChanges": sample_changes,
            "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        }),
    )
}

/// Count 6-connected (face-adjacent) non-air block components in `O(N)` time
/// over the sparse block set without iterating empty bounding-box air voxels.
fn count_sparse_face_components(schem: &UniversalSchematic) -> usize {
    let mut remaining: HashSet<(i32, i32, i32)> = HashSet::new();
    for (bp, bs) in schem.iter_blocks() {
        if !is_air_name(bs.get_name()) {
            remaining.insert((bp.x, bp.y, bp.z));
        }
    }
    let mut components = 0usize;
    let mut queue = VecDeque::new();
    while let Some(&start) = remaining.iter().next() {
        remaining.remove(&start);
        components += 1;
        queue.push_back(start);
        while let Some((x, y, z)) = queue.pop_front() {
            const OFFSETS: [(i32, i32, i32); 6] = [
                (1, 0, 0),
                (-1, 0, 0),
                (0, 1, 0),
                (0, -1, 0),
                (0, 0, 1),
                (0, 0, -1),
            ];
            for (dx, dy, dz) in OFFSETS {
                if let (Some(nx), Some(ny), Some(nz)) =
                    (x.checked_add(dx), y.checked_add(dy), z.checked_add(dz))
                {
                    let nb = (nx, ny, nz);
                    if remaining.remove(&nb) {
                        queue.push_back(nb);
                    }
                }
            }
        }
    }
    components
}

pub fn inspect_grid(grid_bytes: &[u8]) -> Result<String, String> {
    let t0 = Instant::now();
    let grid = decode_nbg1(grid_bytes)?;
    let schem = schematic_from_grid(&grid, "inspect")?;
    let fp = fingerprint(&schem, &FingerprintSpec::exact());

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut repeaters = 0usize;
    let mut comparators = 0usize;
    let mut torches = 0usize;
    let mut wires = 0usize;
    let mut pistons = 0usize;
    let mut observers = 0usize;
    let mut lamps = 0usize;

    for b in &grid.blocks {
        if let Some(state_str) = grid.palette.get(b[3] as usize) {
            let base = state_str.split_once('[').map_or(state_str.as_str(), |(id, _)| id);
            *counts.entry(base.to_string()).or_default() += 1;
            let short = base.strip_prefix("minecraft:").unwrap_or(base);
            match short {
                "repeater" => repeaters += 1,
                "comparator" => comparators += 1,
                "redstone_torch" | "redstone_wall_torch" => torches += 1,
                "redstone_wire" => wires += 1,
                "piston" | "sticky_piston" => pistons += 1,
                "observer" => observers += 1,
                "redstone_lamp" => lamps += 1,
                _ => {}
            }
        }
    }

    let mut top: Vec<(String, usize)> = counts.into_iter().collect();
    top.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(12);
    let top_blocks: Vec<Value> = top
        .into_iter()
        .map(|(id, count)| json!({ "id": id, "count": count }))
        .collect();

    let component_count = if grid.blocks.is_empty() {
        0usize
    } else {
        count_sparse_face_components(&schem)
    };

    Ok(json!({
        "fingerprint": fp.to_hex(),
        "blocks": grid.blocks.len(),
        "origin": grid.origin,
        "size": grid.size,
        "paletteCount": grid.palette.len(),
        "connectedComponents": component_count,
        "topBlocks": top_blocks,
        "redstone": {
            "repeaters": repeaters,
            "comparators": comparators,
            "torches": torches,
            "wires": wires,
            "pistons": pistons,
            "observers": observers,
            "lamps": lamps,
        },
        "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
    })
    .to_string())
}

// ============================================================================
// Pillar 6: Auto-Bus, Redstone Auto-Router & DRC
// ============================================================================

fn workspace_from_grid(grid: &Nbg1Grid) -> Result<Workspace, String> {
    let mut ws = Workspace::new();
    for b in &grid.blocks {
        let x = grid.origin[0]
            .checked_add(b[0])
            .ok_or_else(|| "Grid block X coordinate overflows i32".to_string())?;
        let y = grid.origin[1]
            .checked_add(b[1])
            .ok_or_else(|| "Grid block Y coordinate overflows i32".to_string())?;
        let z = grid.origin[2]
            .checked_add(b[2])
            .ok_or_else(|| "Grid block Z coordinate overflows i32".to_string())?;
        if let Some(state_str) = grid.palette.get(b[3] as usize) {
            if !is_air_name(state_str.split_once('[').map_or(state_str.as_str(), |(id, _)| id)) {
                ws.force(RPos::new(x, y, z), state_str);
            }
        }
    }
    Ok(ws)
}

fn parse_analog_mode(opts: &Value) -> bool {
    if let Some(v) = opts
        .get("analog")
        .or_else(|| opts.get("analogMode"))
        .or_else(|| opts.get("analog_mode"))
        .and_then(Value::as_bool)
    {
        return v;
    }
    opts.get("encoding")
        .or_else(|| opts.get("mode"))
        .and_then(Value::as_str)
        .is_some_and(|s| {
            matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "analog" | "hex" | "comparator" | "ss"
            )
        })
}

fn parse_bridge_mode(opts: &Value) -> bool {
    opts.get("bridge")
        .or_else(|| opts.get("allowBridges"))
        .or_else(|| opts.get("allow_bridges"))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn configure_router(pins: &[RPos], opts: &Value) -> RedstoneRouter {
    let mut router = RedstoneRouter::new();
    let analog = parse_analog_mode(opts);
    let bridge = parse_bridge_mode(opts);
    let glass_towers = opts
        .get("glassTowers")
        .or_else(|| opts.get("glass_towers"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if analog || !bridge {
        // Analog lines cannot pass through 15-boost torch ladders or decaying
        // glass towers; non-bridge mode keeps routing planar.
        router.vias = nucleation::routing::ViaRegistry::empty();
    } else if glass_towers {
        router = router.with_glass_towers();
    }
    let margin = opts.get("margin").and_then(Value::as_i64).unwrap_or(8) as i32;
    let y_margin_lo = if bridge { (margin / 2).max(4) } else { 0 };
    let y_margin_hi = if bridge { margin.max(8) } else { 0 };

    if let Some(b) = opts.get("bounds").and_then(Value::as_array) {
        if b.len() == 2 {
            if let (Ok(lo), Ok(hi)) = (parse_p3_i32(&b[0], "bounds[0]"), parse_p3_i32(&b[1], "bounds[1]"))
            {
                router.bounds = Some(nucleation::routing::Aabb::new(
                    RPos::new(lo.0, lo.1, lo.2),
                    RPos::new(hi.0, hi.1, hi.2),
                ));
            }
        }
    } else if !pins.is_empty() {
        let mut mn = [i32::MAX; 3];
        let mut mx = [i32::MIN; 3];
        for p in pins {
            mn[0] = mn[0].min(p.x);
            mn[1] = mn[1].min(p.y);
            mn[2] = mn[2].min(p.z);
            mx[0] = mx[0].max(p.x);
            mx[1] = mx[1].max(p.y);
            mx[2] = mx[2].max(p.z);
        }
        let y_min = opts
            .get("yMin")
            .or_else(|| opts.get("y_min"))
            .and_then(Value::as_i64)
            .map(|v| v as i32)
            .unwrap_or_else(|| mn[1].saturating_sub(y_margin_lo));
        let y_max = opts
            .get("yMax")
            .or_else(|| opts.get("y_max"))
            .and_then(Value::as_i64)
            .map(|v| v as i32)
            .unwrap_or_else(|| mx[1].saturating_add(y_margin_hi));
        router.bounds = Some(nucleation::routing::Aabb::new(
            RPos::new(
                mn[0].saturating_sub(margin),
                y_min,
                mn[2].saturating_sub(margin),
            ),
            RPos::new(
                mx[0].saturating_add(margin),
                y_max,
                mx[2].saturating_add(margin),
            ),
        ));
    }

    if let Some(mn) = opts
        .get("maxNodes")
        .or_else(|| opts.get("max_nodes"))
        .or_else(|| opts.get("maxIter"))
        .and_then(Value::as_u64)
    {
        router.max_iter = mn as usize;
    }
    if let Some(r) = opts.get("refresh").and_then(Value::as_u64) {
        router.budget.refresh = r as u32;
    }
    if let Some(sc) = opts
        .get("stairCap")
        .or_else(|| opts.get("stair_cap"))
        .and_then(Value::as_u64)
    {
        router.budget.stair_cap = sc as u8;
    }
    if let Some(rounds) = opts
        .get("congestionRounds")
        .or_else(|| opts.get("maxRounds"))
        .and_then(Value::as_u64)
    {
        router.congestion.max_rounds = rounds as usize;
    }
    router
}

fn set_repeater_delay_str(block: &str, new_delay: u8) -> String {
    let d = new_delay.clamp(1, 4);
    if let Some((name, rest)) = block.split_once('[') {
        if let Some(body) = rest.strip_suffix(']') {
            let mut found = false;
            let parts: Vec<String> = body
                .split(',')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    if p.starts_with("delay=") {
                        found = true;
                        format!("delay={d}")
                    } else {
                        p.to_string()
                    }
                })
                .collect();
            let mut joined = parts.join(",");
            if !found {
                if !joined.is_empty() {
                    joined.push(',');
                }
                joined.push_str(&format!("delay={d}"));
            }
            return format!("{name}[{joined}]");
        }
    }
    rblocks::repeater(rblocks::facing_of(block).unwrap_or("north"), d)
}

fn measure_lane_timing(
    ws: &Workspace,
    path: &[RPos],
    base_cells: &BTreeMap<RPos, String>,
) -> (u32, usize, Vec<RPos>) {
    let mut delay_rt = 0u32;
    let mut repeaters = 0usize;
    let mut tunable_repeaters = Vec::new();
    let mut seen_repeaters = HashSet::new();

    for (i, &p) in path.iter().enumerate() {
        if let Some(b) = ws.get(p) {
            if rblocks::is_repeater(b) && seen_repeaters.insert(p) {
                delay_rt += rblocks::repeater_delay(b);
                repeaters += 1;
                if !base_cells.contains_key(&p) {
                    tunable_repeaters.push(p);
                }
            } else if rblocks::is_comparator(b) && seen_repeaters.insert(p) {
                delay_rt += 1;
                repeaters += 1;
            }
        }
        // Account for vertical torch-ladder ticks between consecutive path nodes.
        if i > 0 {
            let prev = path[i - 1];
            if p.y > prev.y + 1 && (p.x != prev.x || p.z != prev.z) {
                for y in (prev.y + 1)..p.y {
                    if ws.get(RPos::new(p.x, y, p.z)).is_some_and(rblocks::is_torch) {
                        delay_rt += 1;
                    }
                }
            }
        }
    }
    (delay_rt, repeaters, tunable_repeaters)
}

fn delta_grid_from_workspaces(
    base_cells: &BTreeMap<RPos, String>,
    ws: &Workspace,
) -> (Nbg1Grid, usize) {
    let mut palette: Vec<String> = Vec::new();
    let mut pal_map: HashMap<String, u32> = HashMap::new();
    let mut raw: Vec<(i32, i32, i32, u32)> = Vec::new();
    let mut min = [i32::MAX; 3];
    let mut max = [i32::MIN; 3];

    for (&p, block) in ws.cells() {
        if base_cells.get(&p).is_some_and(|old| old == block) {
            continue;
        }
        let idx = if let Some(&i) = pal_map.get(block) {
            i
        } else {
            let i = palette.len() as u32;
            pal_map.insert(block.clone(), i);
            palette.push(block.clone());
            i
        };
        min[0] = min[0].min(p.x);
        min[1] = min[1].min(p.y);
        min[2] = min[2].min(p.z);
        max[0] = max[0].max(p.x);
        max[1] = max[1].max(p.y);
        max[2] = max[2].max(p.z);
        raw.push((p.x, p.y, p.z, idx));
    }

    if raw.is_empty() {
        return (
            Nbg1Grid {
                origin: [0, 0, 0],
                size: [0, 0, 0],
                palette: Vec::new(),
                blocks: Vec::new(),
                meta_json: "{}".to_string(),
            },
            0,
        );
    }
    let size = [
        max[0] - min[0] + 1,
        max[1] - min[1] + 1,
        max[2] - min[2] + 1,
    ];
    let blocks: Vec<[i32; 4]> = raw
        .into_iter()
        .map(|(x, y, z, idx)| [x - min[0], y - min[1], z - min[2], idx as i32])
        .collect();
    let count = blocks.len();
    (
        Nbg1Grid {
            origin: min,
            size,
            palette,
            blocks,
            meta_json: "{}".to_string(),
        },
        count,
    )
}

const LANE_COLORS: [&str; 16] = [
    "white",
    "orange",
    "magenta",
    "light_blue",
    "yellow",
    "lime",
    "pink",
    "cyan",
    "purple",
    "blue",
    "brown",
    "green",
    "red",
    "light_gray",
    "gray",
    "black",
];

enum SupportBlockSpec {
    Single(String),
    Cycle {
        label: &'static str,
        suffix: &'static str,
    },
}

impl SupportBlockSpec {
    fn label(&self) -> String {
        match self {
            SupportBlockSpec::Single(id) => id.clone(),
            SupportBlockSpec::Cycle { label, .. } => (*label).to_string(),
        }
    }

    fn block_for_lane(&self, lane: usize) -> String {
        match self {
            SupportBlockSpec::Single(id) => id.clone(),
            SupportBlockSpec::Cycle { suffix, .. } => {
                format!("minecraft:{}_{suffix}", LANE_COLORS[lane % LANE_COLORS.len()])
            }
        }
    }
}

fn parse_support_block(opts: &Value) -> Result<SupportBlockSpec, String> {
    let raw = opts
        .get("supportBlock")
        .or_else(|| opts.get("support_block"))
        .or_else(|| opts.get("block"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return Ok(SupportBlockSpec::Single(rblocks::STONE.to_string()));
    }
    let lower = raw.to_ascii_lowercase();
    let key = lower.strip_prefix("minecraft:").unwrap_or(&lower);
    match key {
        "wool" | "rainbow" => Ok(SupportBlockSpec::Cycle {
            label: "wool",
            suffix: "wool",
        }),
        "concrete" => Ok(SupportBlockSpec::Cycle {
            label: "concrete",
            suffix: "concrete",
        }),
        "terracotta" => Ok(SupportBlockSpec::Cycle {
            label: "terracotta",
            suffix: "terracotta",
        }),
        _ => {
            let id = normalize_block_id(raw);
            let bare = id.split_once('[').map_or(id.as_str(), |(name, _)| name);
            if is_air_name(bare) {
                return Err("supportBlock cannot be air".into());
            }
            Ok(SupportBlockSpec::Single(id))
        }
    }
}

fn parse_waypoints(opts: &Value) -> Result<Vec<RPos>, String> {
    let Some(val) = opts.get("waypoints") else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let arr = val
        .as_array()
        .ok_or_else(|| "waypoints must be an array of [x,y,z] coordinates".to_string())?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let (x, y, z) = parse_p3_i32(item, &format!("waypoints[{i}]"))?;
        out.push(RPos::new(x, y, z));
    }
    Ok(out)
}

#[inline]
fn is_route_support_block(block: &str) -> bool {
    block == rblocks::role_block("route") || block == rblocks::STONE
}

fn parse_paint_floor(opts: &Value, support_spec: &SupportBlockSpec) -> bool {
    if let Some(v) = opts
        .get("paintFloor")
        .or_else(|| opts.get("paint_floor"))
        .and_then(Value::as_bool)
    {
        return v;
    }
    matches!(support_spec, SupportBlockSpec::Cycle { .. })
}

fn bare_block_name(block: &str) -> &str {
    let id = block.split_once('[').map_or(block, |(n, _)| n);
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// True when an existing solid block in `base_cells` is a plain structural
/// building block that can safely be color-coded with another solid conductor
/// without altering any redstone mechanics or tile-entity data.
fn is_paintable_floor_block(pos: RPos, base_cells: &BTreeMap<RPos, String>) -> bool {
    let Some(existing) = base_cells.get(&pos) else {
        return false;
    };
    if !rblocks::is_solid_block(existing) {
        return false;
    }
    let name = bare_block_name(existing);
    if matches!(
        name,
        "redstone_lamp"
            | "redstone_block"
            | "target"
            | "observer"
            | "piston"
            | "sticky_piston"
            | "dispenser"
            | "dropper"
            | "hopper"
            | "furnace"
            | "blast_furnace"
            | "smoker"
            | "barrel"
            | "chest"
            | "trapped_chest"
            | "ender_chest"
            | "jukebox"
            | "note_block"
            | "tnt"
            | "slime_block"
            | "honey_block"
            | "command_block"
            | "chain_command_block"
            | "repeating_command_block"
            | "structure_block"
            | "jigsaw"
            | "beacon"
            | "spawner"
            | "bedrock"
            | "barrier"
            | "crafter"
            | "lectern"
            | "chiseled_bookshelf"
            | "decorated_pot"
            | "sculk_sensor"
            | "calibrated_sculk_sensor"
            | "sculk_catalyst"
            | "sculk_shrieker"
            | "respawn_anchor"
            | "lodestone"
    ) || name.ends_with("shulker_box")
        || name.ends_with("copper_bulb")
        || name.ends_with("ore")
    {
        return false;
    }
    // Keep blocks with pre-existing attached wall/underside redstone intact.
    for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, -1, 0)] {
        if let Some(nb) = base_cells.get(&pos.offset(dx, dy, dz)) {
            let nbn = bare_block_name(nb);
            if nbn == "redstone_wall_torch"
                || nbn == "lever"
                || nbn.ends_with("_button")
                || nbn.ends_with("_sign")
                || nbn == "tripwire_hook"
            {
                return false;
            }
        }
    }
    true
}

fn nudge_waypoint_cell(
    base_cells: &BTreeMap<RPos, String>,
    target: RPos,
    claimed: &HashSet<RPos>,
) -> RPos {
    let is_clear_of_claimed = |cand: RPos| -> bool {
        !claimed.iter().any(|&c| {
            c == cand || ((c.x - cand.x).abs() + (c.z - cand.z).abs() == 1 && (c.y - cand.y).abs() <= 1)
        })
    };
    let sup_ok = |cand: RPos| -> bool {
        let sup = cand.offset(0, -1, 0);
        base_cells
            .get(&sup)
            .is_none_or(|b| rblocks::is_sturdy_support(b))
    };
    let mut fallback = None;
    for dy in [0, 1, -1, 2] {
        let cand = target.offset(0, dy, 0);
        if !base_cells.contains_key(&cand) && sup_ok(cand) {
            if is_clear_of_claimed(cand) {
                return cand;
            }
            if fallback.is_none() {
                fallback = Some(cand);
            }
        }
    }
    fallback.unwrap_or(target)
}

/// Resolve a pin clicked on a terminal redstone device (repeater, comparator,
/// lever, redstone_lamp, target, redstone_block) to a routable wire cell when
/// applicable, leaving air and existing redstone_wire pins untouched.
fn resolve_terminal_pin(
    p: RPos,
    toward: RPos,
    is_src: bool,
    base_cells: &BTreeMap<RPos, String>,
) -> RPos {
    let Some(blk) = base_cells.get(&p) else {
        return p;
    };
    if rblocks::is_dust(blk) {
        return p;
    }
    // Repeater / comparator: facing names the INPUT side.
    if rblocks::is_repeater(blk) || rblocks::is_comparator(blk) {
        if let Some(f) = rblocks::facing_of(blk) {
            if let Some((dx, dy, dz)) = rblocks::facing_vec(f) {
                let adj = if is_src {
                    p.offset(-dx, -dy, -dz) // output front
                } else {
                    p.offset(dx, dy, dz) // input back
                };
                if base_cells.get(&adj).is_none_or(|b| rblocks::is_dust(b)) {
                    return adj;
                }
            }
        }
    }
    // Lamp / target / lever / redstone_block / torch: pick nearest free/dust horizontal cell.
    let name = bare_block_name(blk);
    if matches!(
        name,
        "redstone_lamp"
            | "target"
            | "lever"
            | "redstone_block"
            | "redstone_torch"
            | "redstone_wall_torch"
    ) {
        let mut best: Option<(i32, RPos)> = None;
        for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0)] {
            if dy == 1 && !matches!(name, "redstone_lamp" | "target" | "redstone_block") {
                continue;
            }
            let cand = p.offset(dx, dy, dz);
            let cell_ok = base_cells.get(&cand).is_none_or(|b| rblocks::is_dust(b));
            let sup_ok = base_cells
                .get(&cand.offset(0, -1, 0))
                .is_none_or(|b| rblocks::is_sturdy_support(b));
            if cell_ok && sup_ok {
                let dist = (cand.x - toward.x).abs()
                    + (cand.y - toward.y).abs()
                    + (cand.z - toward.z).abs();
                if best.is_none_or(|(bd, _)| dist < bd) {
                    best = Some((dist, cand));
                }
            }
        }
        if let Some((_, adj)) = best {
            return adj;
        }
    }
    p
}

/// Structured failed-pin/waypoint diagnostic entry serialized into `failedPins`
/// for red X-Ray shader failure bezels and inline UI reasons in Fabric, Spigot,
/// and the Web Workbench.
#[derive(Clone, Debug)]
struct FailedPin {
    pos: RPos,
    label: String,
    bit: Option<usize>,
    role: &'static str,
    reason: String,
}

fn failed_pins_json(pins: &[FailedPin]) -> Value {
    Value::Array(
        pins.iter()
            .map(|fp| {
                json!({
                    "pos": [fp.pos.x, fp.pos.y, fp.pos.z],
                    "label": fp.label,
                    "bit": fp.bit,
                    "role": fp.role,
                    "reason": fp.reason,
                })
            })
            .collect(),
    )
}

fn push_route_error_pins(
    err: &RouteError,
    bit: usize,
    src: RPos,
    dst: RPos,
    out: &mut Vec<FailedPin>,
) {
    match err {
        RouteError::InvalidEndpoint {
            role, pos, reason, ..
        } => {
            let (tag, r_str) = if role == "src" {
                (format!("S{bit}"), "src")
            } else {
                (format!("D{bit}"), "dst")
            };
            out.push(FailedPin {
                pos: *pos,
                label: tag,
                bit: Some(bit),
                role: r_str,
                reason: reason.clone(),
            });
        }
        other => {
            let reason = format!("{other}");
            out.push(FailedPin {
                pos: dst,
                label: format!("D{bit}"),
                bit: Some(bit),
                role: "dst",
                reason: reason.clone(),
            });
            out.push(FailedPin {
                pos: src,
                label: format!("S{bit}"),
                bit: Some(bit),
                role: "src",
                reason,
            });
        }
    }
}

/// Pre-flight check bus pin spacing, label pre-existing redstone_wire stubs at
/// source/dest pins so the router joins them cleanly, AND protect every other
/// pre-existing unlabeled `redstone_wire` in the world as a foreign net so
/// routed buses automatically bridge over/under existing circuits without shorts.
fn seed_pin_labels_and_check_spacing(
    ws: &mut Workspace,
    base_cells: &BTreeMap<RPos, String>,
    src_positions: &[RPos],
    dst_positions: &[RPos],
    labels: &[String],
) -> Result<(), (String, Vec<FailedPin>)> {
    let bits = src_positions.len();
    // 1. Check pin-to-pin collisions and pitch-1 adjacency on each end.
    for (side, role, pins) in [("S", "src", src_positions), ("D", "dst", dst_positions)] {
        for i in 0..bits {
            for j in (i + 1)..bits {
                let a = pins[i];
                let b = pins[j];
                if a == b {
                    let msg = format!(
                        "{side}{i} and {side}{j} are on the same block ({},{},{})",
                        a.x, a.y, a.z
                    );
                    return Err((
                        msg.clone(),
                        vec![FailedPin {
                            pos: a,
                            label: format!("{side}{i}/{side}{j}"),
                            bit: Some(i),
                            role,
                            reason: msg,
                        }],
                    ));
                }
                if (i64::from(a.x) - i64::from(b.x)).abs()
                    + (i64::from(a.z) - i64::from(b.z)).abs()
                    == 1
                    && (i64::from(a.y) - i64::from(b.y)).abs() <= 1
                {
                    let msg = format!(
                        "{side}{i} ({},{},{}) and {side}{j} ({},{},{}) are adjacent — space bus pins at least 2 blocks apart (1 air gap) to prevent crosstalk",
                        a.x, a.y, a.z, b.x, b.y, b.z
                    );
                    return Err((
                        msg.clone(),
                        vec![
                            FailedPin {
                                pos: a,
                                label: format!("{side}{i}"),
                                bit: Some(i),
                                role,
                                reason: msg.clone(),
                            },
                            FailedPin {
                                pos: b,
                                label: format!("{side}{j}"),
                                bit: Some(j),
                                role,
                                reason: msg,
                            },
                        ],
                    ));
                }
            }
        }
    }

    // 2. Label existing redstone_wire connected components at (or directly
    //    feeding) each pin so clicking either existing dust OR the air cell
    //    immediately adjacent to an output/input stub joins that stub cleanly.
    let mut pin_owner: HashMap<RPos, (usize, &'static str)> = HashMap::new();
    for i in 0..bits {
        pin_owner.insert(src_positions[i], (i, "S"));
        pin_owner.insert(dst_positions[i], (i, "D"));
    }

    for i in 0..bits {
        for (side, role, p) in [("S", "src", src_positions[i]), ("D", "dst", dst_positions[i])] {
            let mut seed_cells: Vec<RPos> = Vec::new();
            if base_cells.get(&p).is_some_and(|b| rblocks::is_dust(b)) {
                seed_cells.push(p);
            } else {
                // Air pin directly next to an existing unlabeled wire stub:
                // treat that wire as this pin's port stub unless it touches another bit.
                for nb in nucleation::routing::nets::neighbours(base_cells, p) {
                    if ws.label(nb).is_none() {
                        seed_cells.push(nb);
                    }
                }
            }
            for seed in seed_cells {
                if let Some(existing_lab) = ws.label(seed) {
                    if existing_lab == labels[i] {
                        continue;
                    }
                    let msg = format!(
                        "{side}{i} ({},{},{}) is already electrically connected to '{existing_lab}' via existing redstone wire",
                        p.x, p.y, p.z
                    );
                    return Err((
                        msg.clone(),
                        vec![FailedPin {
                            pos: p,
                            label: format!("{side}{i}"),
                            bit: Some(i),
                            role,
                            reason: msg,
                        }],
                    ));
                }
                // BFS the connected pre-existing dust stub.
                let mut stack = vec![seed];
                let mut comp = Vec::new();
                let mut visited = HashSet::new();
                visited.insert(seed);
                let mut touches_other_bit: Option<(usize, &'static str, RPos)> = None;
                while let Some(cur) = stack.pop() {
                    comp.push(cur);
                    if let Some(&(other_i, other_side)) = pin_owner.get(&cur) {
                        if other_i != i {
                            touches_other_bit = Some((other_i, other_side, cur));
                        }
                    }
                    for nb in nucleation::routing::nets::neighbours(base_cells, cur) {
                        if visited.insert(nb) {
                            if let Some(&(other_i, other_side)) = pin_owner.get(&nb) {
                                if other_i != i {
                                    touches_other_bit = Some((other_i, other_side, nb));
                                }
                            }
                            stack.push(nb);
                        }
                    }
                }
                if let Some((other_i, other_side, nb)) = touches_other_bit {
                    if seed == p {
                        let msg = format!(
                            "{side}{i} ({},{},{}) is already shorted to {other_side}{other_i} ({},{},{}) via existing redstone wire",
                            p.x, p.y, p.z, nb.x, nb.y, nb.z
                        );
                        return Err((
                            msg.clone(),
                            vec![
                                FailedPin {
                                    pos: p,
                                    label: format!("{side}{i}"),
                                    bit: Some(i),
                                    role,
                                    reason: msg.clone(),
                                },
                                FailedPin {
                                    pos: nb,
                                    label: format!("{other_side}{other_i}"),
                                    bit: Some(other_i),
                                    role: if other_side == "S" { "src" } else { "dst" },
                                    reason: msg,
                                },
                            ],
                        ));
                    }
                    // Air pin near a shared wire: leave unlabeled so Step 3 protects it.
                    continue;
                }
                for cell in comp {
                    ws.set_label(cell, &labels[i]);
                }
            }
        }
    }

    // 3. Protect all remaining pre-existing unlabeled redstone_wire in the
    //    world so routed buses maintain full electrical clearance and cleanly
    //    bridge over/under existing circuits (e.g., orthogonal crossing buses!).
    for (&pos, blk) in base_cells {
        if rblocks::is_dust(blk) && ws.label(pos).is_none() {
            ws.set_label(pos, "__existing_world__");
        }
    }
    Ok(())
}

/// Detect whether `src_pins -> waypoints -> dst_pins` reverses the bus ribbon
/// order (crossed / twisted lanes).
fn detect_bus_twist(src_pins: &[RPos], dst_pins: &[RPos], waypoints: &[RPos]) -> bool {
    let bits = src_pins.len();
    if bits < 2 || dst_pins.len() != bits {
        return false;
    }
    let denom = bits as f64;
    let s_avg = (
        src_pins.iter().map(|p| p.x as f64).sum::<f64>() / denom,
        src_pins.iter().map(|p| p.z as f64).sum::<f64>() / denom,
    );
    let d_avg = (
        dst_pins.iter().map(|p| p.x as f64).sum::<f64>() / denom,
        dst_pins.iter().map(|p| p.z as f64).sum::<f64>() / denom,
    );
    let mut spread = (
        src_pins[bits - 1].x as f64 - src_pins[0].x as f64,
        src_pins[bits - 1].z as f64 - src_pins[0].z as f64,
    );
    let d_span = (
        dst_pins[bits - 1].x as f64 - dst_pins[0].x as f64,
        dst_pins[bits - 1].z as f64 - dst_pins[0].z as f64,
    );
    let s_len = (spread.0 * spread.0 + spread.1 * spread.1).sqrt();
    let d_len = (d_span.0 * d_span.0 + d_span.1 * d_span.1).sqrt();
    if s_len < 0.5 || d_len < 0.5 {
        return false;
    }
    // Propagate expected ribbon orientation through each waypoint bend.
    for (k, &wk) in waypoints.iter().enumerate() {
        let prev = if k == 0 {
            s_avg
        } else {
            (waypoints[k - 1].x as f64, waypoints[k - 1].z as f64)
        };
        let next = if k + 1 == waypoints.len() {
            d_avg
        } else {
            (waypoints[k + 1].x as f64, waypoints[k + 1].z as f64)
        };
        let in_xz = (wk.x as f64 - prev.0, wk.z as f64 - prev.1);
        let out_xz = (next.0 - wk.x as f64, next.1 - wk.z as f64);
        let out_len = (out_xz.0 * out_xz.0 + out_xz.1 * out_xz.1).sqrt();
        let axis_len = (spread.0 * spread.0 + spread.1 * spread.1).sqrt();
        if axis_len > 0.0
            && out_len > 0.0
            && (spread.0 * out_xz.0 + spread.1 * out_xz.1).abs() > 0.65 * axis_len * out_len
        {
            let cross = in_xz.0 * out_xz.1 - in_xz.1 * out_xz.0;
            spread = if cross < 0.0 {
                (spread.1, -spread.0)
            } else {
                (-spread.1, spread.0)
            };
        }
    }
    let exp_len = (spread.0 * spread.0 + spread.1 * spread.1).sqrt();
    let dot = spread.0 * d_span.0 + spread.1 * d_span.1;
    dot < -0.5 * exp_len * d_len
}

fn record_path_support_ownership(
    ws: &Workspace,
    base_cells: &BTreeMap<RPos, String>,
    path: &[RPos],
    lane: usize,
    paint_floor: bool,
    owners: &mut HashMap<RPos, usize>,
) {
    let mut claim = |pos: RPos| {
        if !base_cells.contains_key(&pos) {
            if ws.get(pos).is_some_and(is_route_support_block) {
                owners.entry(pos).or_insert(lane);
            }
        } else if paint_floor && is_paintable_floor_block(pos, base_cells) {
            owners.entry(pos).or_insert(lane);
        }
    };
    for (j, &p) in path.iter().enumerate() {
        claim(p.offset(0, -1, 0));
        if j > 0 {
            let prev = path[j - 1];
            if p.y > prev.y + 1 || (p.x - prev.x).abs() + (p.z - prev.z).abs() > 1 {
                let dx = (p.x - prev.x).signum();
                let dz = (p.z - prev.z).signum();
                let entry = prev.offset(dx, 0, dz);
                claim(entry.offset(0, -1, 0));
                for y in prev.y..=p.y {
                    claim(RPos::new(p.x, y, p.z));
                }
            }
        }
    }
}

fn assign_unclaimed_leg_supports(
    ws: &Workspace,
    base_cells: &BTreeMap<RPos, String>,
    routed: &[(usize, Vec<RPos>)],
    owners: &mut HashMap<RPos, usize>,
) {
    if routed.is_empty() {
        return;
    }
    for (&pos, block) in ws.cells() {
        if base_cells.contains_key(&pos)
            || !is_route_support_block(block)
            || owners.contains_key(&pos)
        {
            continue;
        }
        let mut best_lane = routed[0].0;
        let mut best_dist = i64::MAX;
        for (lane, path) in routed {
            for &p in path {
                let dist = (pos.x as i64 - p.x as i64).abs()
                    + (pos.y as i64 - p.y as i64).abs()
                    + (pos.z as i64 - p.z as i64).abs();
                if dist < best_dist {
                    best_dist = dist;
                    best_lane = *lane;
                }
            }
        }
        owners.insert(pos, best_lane);
    }
}

fn apply_support_blocks(
    ws: &mut Workspace,
    base_cells: &BTreeMap<RPos, String>,
    spec: &SupportBlockSpec,
    paint_floor: bool,
    owners: &HashMap<RPos, usize>,
) {
    let mut updates: Vec<(RPos, String)> = ws
        .cells()
        .iter()
        .filter(|(pos, block)| !base_cells.contains_key(pos) && is_route_support_block(block))
        .filter_map(|(&pos, block)| {
            let lane = owners.get(&pos).copied().unwrap_or(0);
            let target = spec.block_for_lane(lane);
            (block.as_str() != target.as_str()).then_some((pos, target))
        })
        .collect();

    if paint_floor {
        for (&pos, &lane) in owners {
            if !base_cells.contains_key(&pos) || !is_paintable_floor_block(pos, base_cells) {
                continue;
            }
            let target = spec.block_for_lane(lane);
            // Only swap an existing solid conductor with another solid conductor.
            if !rblocks::is_solid_block(&target) {
                continue;
            }
            if ws.get(pos) != Some(target.as_str()) {
                updates.push((pos, target));
            }
        }
    }

    for (pos, target) in updates {
        ws.force(pos, &target);
    }
}

/// Check if an interior straight dust cell `path[idx]` can safely be promoted
/// to an axis-aligned repeater without breaking turns, climbs, or locking a
/// perpendicular repeater.
fn can_promote_to_repeater(
    ws: &Workspace,
    base_cells: &BTreeMap<RPos, String>,
    path: &[RPos],
    idx: usize,
) -> Option<&'static str> {
    if idx == 0 || idx + 1 >= path.len() {
        return None;
    }
    let pr = path[idx - 1];
    let p = path[idx];
    let nx = path[idx + 1];
    if base_cells.contains_key(&p) {
        return None;
    }
    if !ws.get(p).is_some_and(rblocks::is_dust) {
        return None;
    }
    if pr.y != p.y || p.y != nx.y {
        return None;
    }
    let dx1 = p.x - pr.x;
    let dz1 = p.z - pr.z;
    let dx2 = nx.x - p.x;
    let dz2 = nx.z - p.z;
    if (dx1, dz1) != (dx2, dz2) || (dx1.abs() + dz1.abs()) != 1 {
        return None;
    }
    let sup = p.offset(0, -1, 0);
    if !ws.sturdy_up_at(sup) {
        return None;
    }
    // Avoid side-locking an adjacent perpendicular repeater.
    let perp = [(-dz1, dx1), (dz1, -dx1)];
    for (px, pz) in perp {
        let nb = p.offset(px, 0, pz);
        if let Some(b) = ws.get(nb) {
            if rblocks::is_repeater(b) || rblocks::is_comparator(b) {
                return None;
            }
        }
    }
    rblocks::facing_name(pr.x - p.x, pr.z - p.z)
}

/// Post-stitch signal-strength audit for multi-waypoint paths: guarantees no
/// stitched path ever decays to 0 across a waypoint seam by promoting an
/// eligible straight dust cell to a 1-rt repeater whenever strength would drop
/// below 1.
fn ensure_path_signal_continuity(
    ws: &mut Workspace,
    base_cells: &BTreeMap<RPos, String>,
    path: &[RPos],
) {
    if path.len() < 15 {
        return;
    }
    let mut pwr: i32 = 15;
    let mut last_eligible: Option<(usize, &'static str)> = None;
    for i in 0..path.len() {
        let p = path[i];
        if i > 0 {
            let prev = path[i - 1];
            if p.y > prev.y + 1 {
                // Torch ladder resets to 15; glass tower decays by (p.y - prev.y).
                let has_torch = ((prev.y + 1)..p.y)
                    .any(|y| ws.get(RPos::new(p.x, y, p.z)).is_some_and(rblocks::is_torch));
                if has_torch {
                    pwr = 15;
                    last_eligible = None;
                    continue;
                } else {
                    pwr -= p.y - prev.y;
                }
            } else {
                pwr -= 1;
            }
        }
        if ws.get(p).is_some_and(rblocks::is_repeater) {
            pwr = 15;
            last_eligible = None;
            continue;
        }
        if let Some(facing) = can_promote_to_repeater(ws, base_cells, path, i) {
            last_eligible = Some((i, facing));
        }
        if pwr <= 1 {
            if let Some((ri, facing)) = last_eligible.take() {
                ws.force(path[ri], &rblocks::repeater(facing, 1));
                // Recompute remaining power from promoted repeater `ri` to `i`.
                let mut rem = 15i32;
                for k in (ri + 1)..=i {
                    let dy = path[k].y - path[k - 1].y;
                    rem -= if dy > 1 { dy } else { 1 };
                }
                pwr = rem;
            }
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum AnalogPrev {
    Dust,
    StrideDust,
    Comp,
    WeakBlock,
    StrongBlock,
}

fn is_straight_flat(path: &[RPos], idx: usize) -> bool {
    if idx == 0 || idx + 1 >= path.len() {
        return false;
    }
    let pr = path[idx - 1];
    let p = path[idx];
    let nx = path[idx + 1];
    pr.y == p.y
        && p.y == nx.y
        && (p.x - pr.x, p.z - pr.z) == (nx.x - p.x, nx.z - p.z)
        && ((p.x - pr.x).abs() + (p.z - pr.z).abs() == 1)
}

fn is_corner_flat(path: &[RPos], idx: usize) -> bool {
    if idx == 0 || idx + 1 >= path.len() {
        return false;
    }
    let pr = path[idx - 1];
    let p = path[idx];
    let nx = path[idx + 1];
    pr.y == p.y
        && p.y == nx.y
        && (p.x - pr.x, p.z - pr.z) != (nx.x - p.x, nx.z - p.z)
        && ((p.x - pr.x).abs() + (p.z - pr.z).abs() == 1)
        && ((nx.x - p.x).abs() + (nx.z - p.z).abs() == 1)
}

/// Convert a routed lane into a zero-loss vanilla comparator/analog line that
/// preserves exact signal strength `0..=15`:
/// - Straight runs use `[C][D][B][C]` (3 blocks / 1 rt, 0 SS loss) or `[C][D][C]`.
/// - 90° corners use `[C] -> [B(strong)] -> [C/D]` (0 SS loss).
/// - ±1 Y steps use `[C] -> [B(strong)] -> dust above/below` (0 SS loss).
fn emit_analog_lane(
    ws: &mut Workspace,
    base_cells: &BTreeMap<RPos, String>,
    path: &[RPos],
    label: &str,
    lane: usize,
    owners: &mut HashMap<RPos, usize>,
) {
    let n = path.len();
    if n < 2 {
        return;
    }
    let route_blk = rblocks::role_block("route");
    let mut prev_kind = AnalogPrev::Dust;

    // Ensure src has dust (leave existing base dust intact).
    if !base_cells.contains_key(&path[0]) {
        let _ = ws.support(path[0].offset(0, -1, 0), "route");
        ws.force(path[0], rblocks::DUST);
        ws.set_label(path[0], label);
    }

    for i in 1..n {
        let pr = path[i - 1];
        let p = path[i];
        if base_cells.contains_key(&p) {
            prev_kind = AnalogPrev::Dust;
            continue;
        }
        let _ = ws.support(p.offset(0, -1, 0), "route");

        if i == n - 1 {
            ws.force(p, rblocks::DUST);
            ws.set_label(p, label);
            break;
        }

        let nx = path[i + 1];
        let dx_in = p.x - pr.x;
        let dz_in = p.z - pr.z;
        let dx_out = nx.x - p.x;
        let dz_out = nx.z - p.z;
        let straight = is_straight_flat(path, i);
        let corner = is_corner_flat(path, i);
        let step_up_ahead = pr.y == p.y && nx.y == p.y + 1 && (dx_in, dz_in) == (dx_out, dz_out);
        let step_down_ahead = pr.y == p.y && nx.y == p.y - 1 && (dx_in, dz_in) == (dx_out, dz_out);
        let in_facing = rblocks::facing_name(-dx_in, -dz_in);
        let sup_ok = ws.sturdy_up_at(p.offset(0, -1, 0));

        let place_comp = |ws: &mut Workspace| -> bool {
            if let Some(f) = in_facing {
                if sup_ok {
                    ws.force(p, &rblocks::comparator(f, "compare"));
                    return true;
                }
            }
            false
        };

        let place_block = |ws: &mut Workspace, owners: &mut HashMap<RPos, usize>| {
            ws.force(p, route_blk);
            owners.entry(p).or_insert(lane);
        };

        let place_dust = |ws: &mut Workspace| {
            ws.force(p, rblocks::DUST);
            ws.set_label(p, label);
        };

        match prev_kind {
            AnalogPrev::Dust | AnalogPrev::WeakBlock => {
                if (straight || step_up_ahead) && place_comp(ws) {
                    prev_kind = if step_up_ahead {
                        // Comparator front strong-powers nx's support block directly below nx.
                        AnalogPrev::StrongBlock
                    } else {
                        AnalogPrev::Comp
                    };
                } else if step_down_ahead {
                    let above_nx = RPos::new(nx.x, p.y, nx.z);
                    if !base_cells.contains_key(&above_nx)
                        && ws.get(above_nx).is_none()
                        && place_comp(ws)
                    {
                        ws.force(above_nx, route_blk);
                        owners.entry(above_nx).or_insert(lane);
                        prev_kind = AnalogPrev::StrongBlock;
                    } else {
                        place_dust(ws);
                        prev_kind = AnalogPrev::Dust;
                    }
                } else {
                    place_dust(ws);
                    prev_kind = AnalogPrev::Dust;
                }
            }
            AnalogPrev::Comp => {
                if corner || i == n - 2 {
                    // Previous comparator strong-powers corner or pre-dst block `p`
                    // to exact S so the next cell / `dst` dust reads exact S with 0 loss!
                    place_block(ws, owners);
                    prev_kind = AnalogPrev::StrongBlock;
                } else if straight {
                    let next_is_corner = is_corner_flat(path, i + 1);
                    let next_changes_y = i + 2 < n && path[i + 2].y != p.y;
                    let can_stride = i + 2 < n
                        && is_straight_flat(path, i + 1)
                        && is_straight_flat(path, i + 2)
                        && !base_cells.contains_key(&path[i + 1])
                        && !base_cells.contains_key(&path[i + 2]);
                    if next_is_corner || next_changes_y {
                        // Drive directly with comparator so the corner/step gets a strong block.
                        if place_comp(ws) {
                            prev_kind = AnalogPrev::Comp;
                        } else {
                            place_dust(ws);
                            prev_kind = AnalogPrev::Dust;
                        }
                    } else if can_stride {
                        // Fast 3-block zero-loss stride: [C][D][B][C] (1 rt / 3 blocks).
                        place_dust(ws);
                        prev_kind = AnalogPrev::StrideDust;
                    } else {
                        place_dust(ws);
                        prev_kind = AnalogPrev::Dust;
                    }
                } else if step_up_ahead && place_comp(ws) {
                    prev_kind = AnalogPrev::StrongBlock;
                } else if step_down_ahead {
                    let above_nx = RPos::new(nx.x, p.y, nx.z);
                    if !base_cells.contains_key(&above_nx)
                        && ws.get(above_nx).is_none()
                        && place_comp(ws)
                    {
                        ws.force(above_nx, route_blk);
                        owners.entry(above_nx).or_insert(lane);
                        prev_kind = AnalogPrev::StrongBlock;
                    } else {
                        place_dust(ws);
                        prev_kind = AnalogPrev::Dust;
                    }
                } else {
                    place_dust(ws);
                    prev_kind = AnalogPrev::Dust;
                }
            }
            AnalogPrev::StrideDust => {
                // Weak-powered conductor block between dust and next comparator.
                place_block(ws, owners);
                prev_kind = AnalogPrev::WeakBlock;
            }
            AnalogPrev::StrongBlock => {
                if pr.y != p.y {
                    // Dust on top of or directly beneath the strong-powered step block.
                    place_dust(ws);
                    prev_kind = AnalogPrev::Dust;
                } else if straight && place_comp(ws) {
                    prev_kind = AnalogPrev::Comp;
                } else {
                    place_dust(ws);
                    prev_kind = AnalogPrev::Dust;
                }
            }
        }
    }
}

/// Equalize an analog comparator lane's delay by `+deficit` redstone ticks
/// without losing any signal strength:
/// 1. Replace `[D][B][C]` weak blocks with comparators (`+1 rt`, zero SS loss).
/// 2. Replace `[C][D][C]` dust spacers with comparators (`+1 rt`, zero SS loss).
fn equalize_analog_lane(
    ws: &mut Workspace,
    base_cells: &BTreeMap<RPos, String>,
    path: &[RPos],
    deficit: &mut u32,
) -> u32 {
    let mut added = 0u32;
    if *deficit == 0 || path.len() < 4 {
        return 0;
    }
    // Pass 1: convert straight weak blocks `[D at i-1][B at i][C at i+1]` -> `[D][C][C]`.
    for i in 1..(path.len() - 1) {
        if *deficit == 0 {
            break;
        }
        let p = path[i];
        if base_cells.contains_key(&p) || !is_straight_flat(path, i) {
            continue;
        }
        let is_solid_blk = ws.get(p).is_some_and(is_route_support_block);
        let prev_dust = ws.get(path[i - 1]).is_some_and(rblocks::is_dust);
        let next_comp = ws.get(path[i + 1]).is_some_and(rblocks::is_comparator);
        if is_solid_blk && prev_dust && next_comp && ws.sturdy_up_at(p.offset(0, -1, 0)) {
            if let Some(f) = rblocks::facing_name(path[i - 1].x - p.x, path[i - 1].z - p.z) {
                ws.force(p, &rblocks::comparator(f, "compare"));
                *deficit -= 1;
                added += 1;
            }
        }
    }
    // Pass 2: convert straight dust spacers `[C at i-1][D at i][C at i+1]` -> `[C][C][C]`.
    for i in 1..(path.len() - 1) {
        if *deficit == 0 {
            break;
        }
        let p = path[i];
        if base_cells.contains_key(&p) || !is_straight_flat(path, i) {
            continue;
        }
        let is_dust_cell = ws.get(p).is_some_and(rblocks::is_dust);
        let prev_comp = ws.get(path[i - 1]).is_some_and(rblocks::is_comparator);
        let next_comp = ws.get(path[i + 1]).is_some_and(rblocks::is_comparator);
        if is_dust_cell && prev_comp && next_comp && ws.sturdy_up_at(p.offset(0, -1, 0)) {
            if let Some(f) = rblocks::facing_name(path[i - 1].x - p.x, path[i - 1].z - p.z) {
                ws.force(p, &rblocks::comparator(f, "compare"));
                *deficit -= 1;
                added += 1;
            }
        }
    }
    added
}

fn stitch_path(full: &mut Vec<RPos>, leg: &[RPos]) {
    if leg.is_empty() {
        return;
    }
    if full.last() == Some(&leg[0]) {
        full.extend_from_slice(&leg[1..]);
    } else {
        full.extend_from_slice(leg);
    }
}

fn compute_bus_waypoints(
    src_pins: &[RPos],
    dst_pins: &[RPos],
    waypoints: &[RPos],
    base_cells: &BTreeMap<RPos, String>,
) -> Vec<Vec<RPos>> {
    let bits = src_pins.len();
    if waypoints.is_empty() || bits == 0 {
        return Vec::new();
    }
    let denom = bits as f64;
    let s_avg = (
        src_pins.iter().map(|p| p.x as f64).sum::<f64>() / denom,
        src_pins.iter().map(|p| p.y as f64).sum::<f64>() / denom,
        src_pins.iter().map(|p| p.z as f64).sum::<f64>() / denom,
    );
    let d_avg = (
        dst_pins.iter().map(|p| p.x as f64).sum::<f64>() / denom,
        dst_pins.iter().map(|p| p.y as f64).sum::<f64>() / denom,
        dst_pins.iter().map(|p| p.z as f64).sum::<f64>() / denom,
    );
    let offs: Vec<(i32, i32, i32)> = src_pins
        .iter()
        .map(|p| {
            (
                (p.x as f64 - s_avg.0).round() as i32,
                (p.y as f64 - s_avg.1).round() as i32,
                (p.z as f64 - s_avg.2).round() as i32,
            )
        })
        .collect();
    let mut prev_spread = offs;
    let mut out: Vec<Vec<RPos>> = Vec::with_capacity(waypoints.len());
    for (k, &wk) in waypoints.iter().enumerate() {
        let prev_center = if k == 0 {
            s_avg
        } else {
            let p = waypoints[k - 1];
            (p.x as f64, p.y as f64, p.z as f64)
        };
        let next_center = if k + 1 == waypoints.len() {
            d_avg
        } else {
            let p = waypoints[k + 1];
            (p.x as f64, p.y as f64, p.z as f64)
        };
        let spread_xz = if bits >= 2 {
            let end_span = (
                prev_spread[bits - 1].0 - prev_spread[0].0,
                prev_spread[bits - 1].2 - prev_spread[0].2,
            );
            if end_span != (0, 0) {
                end_span
            } else {
                (
                    prev_spread[1].0 - prev_spread[0].0,
                    prev_spread[1].2 - prev_spread[0].2,
                )
            }
        } else {
            (0, 0)
        };
        let axis_len = ((spread_xz.0 as f64).powi(2) + (spread_xz.1 as f64).powi(2)).sqrt();
        let in_xz = (wk.x as f64 - prev_center.0, wk.z as f64 - prev_center.2);
        let out_xz = (next_center.0 - wk.x as f64, next_center.2 - wk.z as f64);
        let out_len = (out_xz.0 * out_xz.0 + out_xz.1 * out_xz.1).sqrt();
        let dir_xz = (next_center.0 - prev_center.0, next_center.2 - prev_center.2);
        let dir_len = (dir_xz.0 * dir_xz.0 + dir_xz.1 * dir_xz.1).sqrt();
        // Rotate the ribbon perpendicular to the outgoing segment when a bend
        // turns into the current spread axis (falling back to chord dir if out_xz == 0).
        let (check_xz, check_len) = if out_len > 0.0 {
            (out_xz, out_len)
        } else {
            (dir_xz, dir_len)
        };
        let rotate = axis_len > 0.0
            && check_len > 0.0
            && (spread_xz.0 as f64 * check_xz.0 + spread_xz.1 as f64 * check_xz.1).abs()
                > 0.65 * axis_len * check_len;
        let cross = in_xz.0 * out_xz.1 - in_xz.1 * out_xz.0;

        let next_spread: Vec<(i32, i32, i32)> = prev_spread
            .iter()
            .map(|&(ox, oy, oz)| {
                if rotate {
                    if cross < 0.0 {
                        (oz, oy, -ox)
                    } else {
                        (-oz, oy, ox)
                    }
                } else {
                    (ox, oy, oz)
                }
            })
            .collect();

        // At a 90° bend, sum incoming and outgoing offsets to form a mitered
        // corner so every lane stays aligned with both adjacent straight runs.
        // Guard against tight U-bends where the inner lane's miter would
        // overshoot past the previous waypoint layer.
        let mut layer = Vec::with_capacity(bits);
        let mut claimed = HashSet::with_capacity(bits);
        for i in 0..bits {
            let (px, py, pz) = prev_spread[i];
            let (nx, _, nz) = next_spread[i];
            let mut raw = if rotate {
                RPos::new(wk.x + px + nx, wk.y + py, wk.z + pz + nz)
            } else {
                RPos::new(wk.x + px, wk.y + py, wk.z + pz)
            };
            if let Some(prev_layer) = out.last() {
                let prev_p = prev_layer[i];
                let seg_dx = (wk.x - waypoints[k - 1].x) as f64;
                let seg_dz = (wk.z - waypoints[k - 1].z) as f64;
                let lane_dx = (raw.x - prev_p.x) as f64;
                let lane_dz = (raw.z - prev_p.z) as f64;
                if seg_dx * lane_dx + seg_dz * lane_dz < 0.0 {
                    // Tight U-bend: drop the incoming-axis pullback so the inner
                    // lane stays cleanly aligned without doubling back.
                    raw = RPos::new(wk.x + nx, wk.y + py, wk.z + nz);
                }
            }
            let pos = nudge_waypoint_cell(base_cells, raw, &claimed);
            claimed.insert(pos);
            layer.push(pos);
        }
        prev_spread = next_spread;
        out.push(layer);
    }
    out
}

type DetourDeckGroup = Vec<(usize, Vec<RPos>)>;

/// Detect a head-on tall solid obstacle blocking a planar multi-bit bus when no
/// manual waypoints were supplied, and synthesize a clean, zero-crossing
/// split-flank / multi-deck detour plan grouped by deck elevation (Deck 0 first,
/// then Deck 1 at `y + 3`, etc.).
///
/// Returns `None` for non-blocked corridors, low obstacles/crossing buses that
/// can cleanly over-bridge in 3D, or when no valid detour channel fits inside
/// the routing bounds.
fn plan_tall_obstacle_detour(
    src_positions: &[RPos],
    dst_positions: &[RPos],
    base_cells: &BTreeMap<RPos, String>,
    bounds: nucleation::routing::Aabb,
    bridge: bool,
) -> Option<Vec<DetourDeckGroup>> {
    let bits = src_positions.len();
    if bits < 2 || dst_positions.len() != bits {
        return None;
    }
    let y0 = src_positions[0].y;
    if !src_positions.iter().all(|p| p.y == y0) || !dst_positions.iter().all(|p| p.y == y0) {
        return None;
    }

    let denom = bits as f64;
    let s_avg_x = src_positions.iter().map(|p| p.x as f64).sum::<f64>() / denom;
    let s_avg_z = src_positions.iter().map(|p| p.z as f64).sum::<f64>() / denom;
    let d_avg_x = dst_positions.iter().map(|p| p.x as f64).sum::<f64>() / denom;
    let d_avg_z = dst_positions.iter().map(|p| p.z as f64).sum::<f64>() / denom;
    let run_x = (d_avg_x - s_avg_x).abs() >= (d_avg_z - s_avg_z).abs();

    let to_uv = |p: RPos| -> (i32, i32) {
        if run_x { (p.x, p.z) } else { (p.z, p.x) }
    };
    let from_uv = |u: i32, y: i32, v: i32| -> RPos {
        if run_x {
            RPos::new(u, y, v)
        } else {
            RPos::new(v, y, u)
        }
    };

    let s_uv: Vec<(i32, i32)> = src_positions.iter().map(|&p| to_uv(p)).collect();
    let d_uv: Vec<(i32, i32)> = dst_positions.iter().map(|&p| to_uv(p)).collect();

    let s_u_min = s_uv.iter().map(|&(u, _)| u).min()?;
    let s_u_max = s_uv.iter().map(|&(u, _)| u).max()?;
    let d_u_min = d_uv.iter().map(|&(u, _)| u).min()?;
    let d_u_max = d_uv.iter().map(|&(u, _)| u).max()?;
    if i64::from(s_u_max) - i64::from(s_u_min) > 2 || i64::from(d_u_max) - i64::from(d_u_min) > 2 {
        return None;
    }
    let avg_du = if run_x { d_avg_x - s_avg_x } else { d_avg_z - s_avg_z };
    if avg_du.abs() < 6.0 {
        return None;
    }
    let dir: i32 = if avg_du >= 0.0 { 1 } else { -1 };

    // Require predominantly straight parallel lanes (v aligned within <= 2).
    if (0..bits).any(|i| (i64::from(s_uv[i].1) - i64::from(d_uv[i].1)).abs() > 2) {
        return None;
    }

    let mut v_sorted: Vec<usize> = (0..bits).collect();
    v_sorted.sort_by_key(|&i| (s_uv[i].1, i));
    let bus_v_min = s_uv[v_sorted[0]].1;
    let bus_v_max = s_uv[v_sorted[bits - 1]].1;

    let (u_lo, u_hi) = if dir > 0 {
        (s_u_max.checked_add(1)?, d_u_min.checked_sub(1)?)
    } else {
        (d_u_max.checked_add(1)?, s_u_min.checked_sub(1)?)
    };
    if u_lo > u_hi || i64::from(u_hi) - i64::from(u_lo) > 4096 {
        return None;
    }
    let y0_top = y0.checked_add(5)?;

    // Detect whether a TALL head-on obstacle blocks at least half the bus lanes
    // (blocking y0..=y0+5 so a normal 3D bridge cannot simply hop over it).
    let mut blocked_lanes = 0usize;
    let mut tall_blocked_lanes = 0usize;
    for &(_, v) in s_uv.iter().take(bits) {
        let mut lane_blocked = false;
        let mut lane_tall = false;
        for u in u_lo..=u_hi {
            if base_cells.contains_key(&from_uv(u, y0, v)) {
                lane_blocked = true;
                let tall_hits = (y0..=y0_top)
                    .filter(|&y| base_cells.contains_key(&from_uv(u, y, v)))
                    .count();
                if tall_hits >= 5 {
                    lane_tall = true;
                    break;
                }
            }
        }
        if lane_blocked {
            blocked_lanes += 1;
        }
        if lane_tall {
            tall_blocked_lanes += 1;
        }
    }
    if blocked_lanes * 2 < bits || tall_blocked_lanes * 2 < bits {
        return None;
    }

    // Measure obstacle's u-extent across the bus corridor at y0..=y0+2.
    let mut obs_u_min = i32::MAX;
    let mut obs_u_max = i32::MIN;
    for u in u_lo..=u_hi {
        let mut any_occ = false;
        for v in bus_v_min..=bus_v_max {
            if base_cells.contains_key(&from_uv(u, y0, v)) {
                any_occ = true;
                break;
            }
        }
        if any_occ {
            obs_u_min = obs_u_min.min(u);
            obs_u_max = obs_u_max.max(u);
        }
    }
    if obs_u_min > obs_u_max {
        return None;
    }

    let (b_u_min, b_v_min) = to_uv(bounds.min);
    let (b_u_max, b_v_max) = to_uv(bounds.max);
    let b_y_max = bounds.max.y;

    // Expand obstacle's v-extent outward while continuous obstacle blocks sit at y0.
    let mut obs_v_min = bus_v_min;
    while obs_v_min > b_v_min {
        let cand_v = obs_v_min - 1;
        let occ = (obs_u_min..=obs_u_max).any(|u| base_cells.contains_key(&from_uv(u, y0, cand_v)));
        if occ {
            obs_v_min = cand_v;
        } else {
            break;
        }
    }
    let mut obs_v_max = bus_v_max;
    while obs_v_max < b_v_max {
        let cand_v = obs_v_max + 1;
        let occ = (obs_u_min..=obs_u_max).any(|u| base_cells.contains_key(&from_uv(u, y0, cand_v)));
        if occ {
            obs_v_max = cand_v;
        } else {
            break;
        }
    }

    let cell_ok = |p: RPos| -> bool {
        if base_cells.contains_key(&p) {
            return false;
        }
        let sup = p.offset(0, -1, 0);
        base_cells
            .get(&sup)
            .is_none_or(|b| rblocks::is_sturdy_support(b))
    };

    let strip_u_lo = (obs_u_min - 1).max(b_u_min);
    let strip_u_hi = (obs_u_max + 1).min(b_u_max);
    let strip_clear = |y: i32, v: i32| -> bool {
        (strip_u_lo..=strip_u_hi).all(|u| cell_ok(from_uv(u, y, v)))
    };

    // Collect pitch-2 lateral slots on -v and +v flanks at base elevation y0.
    let mut lo_slots = Vec::new();
    let mut v = obs_v_min - 1;
    while v >= b_v_min {
        if strip_clear(y0, v) {
            lo_slots.push(v);
            v -= 2;
        } else {
            v -= 1;
        }
    }
    let mut hi_slots = Vec::new();
    let mut v = obs_v_max + 1;
    while v <= b_v_max {
        if strip_clear(y0, v) {
            hi_slots.push(v);
            v += 2;
        } else {
            v += 1;
        }
    }
    let cap_lo = lo_slots.len();
    let cap_hi = hi_slots.len();
    let total_cap = cap_lo + cap_hi;
    if total_cap == 0 {
        return None;
    }

    let max_decks: usize = if bridge && b_y_max >= y0 + 3 {
        (((b_y_max - y0) / 3) + 1) as usize
    } else {
        1
    };
    if bits > total_cap * max_decks {
        return None;
    }

    let mut split = if cap_lo == 0 {
        0
    } else if cap_hi == 0 {
        bits
    } else {
        (bits * cap_lo + total_cap / 2) / total_cap
    };
    split = split.min(cap_lo * max_decks);
    if bits - split > cap_hi * max_decks {
        split = bits - cap_hi * max_decks;
    }
    if split > cap_lo * max_decks || bits - split > cap_hi * max_decks {
        return None;
    }

    let u_near_src = if dir > 0 { obs_u_min } else { obs_u_max };
    let u_near_dst = if dir > 0 { obs_u_max } else { obs_u_min };
    let first_u_in = u_near_src - dir;
    let first_u_out = u_near_dst + dir;

    let mut decks: Vec<Vec<(usize, Vec<RPos>)>> = vec![Vec::new(); max_decks];

    // Helper to build anchor chain for a single lane on side (-v or +v) and deck `d`.
    let build_lane_anchors =
        |bit: usize, d: usize, rank: usize, lane_v: i32| -> Option<Vec<RPos>> {
            let deck_y = y0 + 3 * (d as i32);
            let s_p = src_positions[bit];
            let d_p = dst_positions[bit];
            let (s_u, s_v) = s_uv[bit];
            let (d_u, d_v) = d_uv[bit];
            let climb = 3 * (d as i32);

            let u_in = first_u_in - dir * (2 * rank as i32);
            let u_out = first_u_out + dir * (2 * rank as i32);
            let min_run_in = climb.max(1);
            let min_run_out = climb.max(1);
            let miter_in_ok = (u_in - s_u) * dir >= min_run_in
                && u_in >= b_u_min
                && u_in <= b_u_max;
            let miter_out_ok = (d_u - u_out) * dir >= min_run_out
                && u_out >= b_u_min
                && u_out <= b_u_max;

            if miter_in_ok && miter_out_ok {
                let turn_in = from_uv(u_in, deck_y, s_v);
                let det_in = from_uv(u_in, deck_y, lane_v);
                let det_out = from_uv(u_out, deck_y, lane_v);
                let turn_out = from_uv(u_out, deck_y, d_v);
                if cell_ok(turn_in) && cell_ok(det_in) && cell_ok(det_out) && cell_ok(turn_out) {
                    return Some(vec![s_p, turn_in, det_in, det_out, turn_out, d_p]);
                }
            }
            // Fallback when obstacle sits very close to src or dst: use 2 pass-by
            // flank anchors so route_all negotiates the tight approach cleanly.
            let det_in = from_uv(first_u_in, deck_y, lane_v);
            let det_out = from_uv(first_u_out, deck_y, lane_v);
            if cell_ok(det_in) && cell_ok(det_out) {
                Some(vec![s_p, det_in, det_out, d_p])
            } else {
                None
            }
        };

    // Assign -v side lanes: outermost bits on Deck 0, inner bits stacked onto Deck 1+.
    let mut lo_cursor = 0usize;
    for (d, deck) in decks.iter_mut().enumerate().take(max_decks) {
        if lo_cursor >= split {
            break;
        }
        let deck_y = y0 + 3 * (d as i32);
        let deck_slots: Vec<i32> = lo_slots
            .iter()
            .copied()
            .filter(|&sv| strip_clear(deck_y, sv))
            .collect();
        let take = (split - lo_cursor).min(deck_slots.len());
        if take == 0 {
            return None;
        }
        let slice = &v_sorted[lo_cursor..(lo_cursor + take)];
        for (idx_in_slice, &bit) in slice.iter().enumerate() {
            // Innermost of this deck slice (take - 1) takes slot 0 (closest to tower);
            // outermost (0) takes slot (take - 1) so lanes nest with zero crossings!
            let rank = take - 1 - idx_in_slice;
            let lane_v = deck_slots[rank];
            let chain = build_lane_anchors(bit, d, rank, lane_v)?;
            deck.push((bit, chain));
        }
        lo_cursor += take;
    }
    if lo_cursor < split {
        return None;
    }

    // Assign +v side lanes: mirror image (outermost bits on Deck 0, inner bits on Deck 1+).
    let mut hi_cursor = bits;
    for (d, deck) in decks.iter_mut().enumerate().take(max_decks) {
        if hi_cursor <= split {
            break;
        }
        let deck_y = y0 + 3 * (d as i32);
        let deck_slots: Vec<i32> = hi_slots
            .iter()
            .copied()
            .filter(|&sv| strip_clear(deck_y, sv))
            .collect();
        let take = (hi_cursor - split).min(deck_slots.len());
        if take == 0 {
            return None;
        }
        let slice = &v_sorted[(hi_cursor - take)..hi_cursor];
        for (rank, &bit) in slice.iter().enumerate() {
            // Innermost of this deck slice (rank 0) takes slot 0 (closest to tower);
            // outermost (rank take - 1) takes slot (take - 1).
            let lane_v = deck_slots[rank];
            let chain = build_lane_anchors(bit, d, rank, lane_v)?;
            deck.push((bit, chain));
        }
        hi_cursor -= take;
    }
    if hi_cursor > split {
        return None;
    }

    decks.retain(|g| !g.is_empty());
    if decks.is_empty() {
        None
    } else {
        Some(decks)
    }
}

/// Maximum span (in blocks along any axis) accepted by a single JNI route request.
/// Prevents extreme/hostile coordinates (e.g. `i32::MIN..=i32::MAX`) from overflowing
/// router arithmetic or causing unbounded A* searches.
const MAX_ROUTE_SPAN: i64 = 2048;
/// Minecraft world coordinate safety bound (leaves generous headroom below `i32::MAX`).
const MAX_ROUTE_COORD: i64 = 60_000_000;

fn validate_route_pins(pins: &[RPos]) -> Result<(), String> {
    if pins.is_empty() {
        return Ok(());
    }
    let (mut min_x, mut max_x) = (i64::MAX, i64::MIN);
    let (mut min_y, mut max_y) = (i64::MAX, i64::MIN);
    let (mut min_z, mut max_z) = (i64::MAX, i64::MIN);
    for p in pins {
        let (x, y, z) = (i64::from(p.x), i64::from(p.y), i64::from(p.z));
        if x.abs() > MAX_ROUTE_COORD || y.abs() > MAX_ROUTE_COORD || z.abs() > MAX_ROUTE_COORD {
            return Err(format!(
                "pin coordinate ({}, {}, {}) out of supported range (±{MAX_ROUTE_COORD})",
                p.x, p.y, p.z
            ));
        }
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        min_z = min_z.min(z);
        max_z = max_z.max(z);
    }
    if max_x - min_x > MAX_ROUTE_SPAN
        || max_y - min_y > MAX_ROUTE_SPAN
        || max_z - min_z > MAX_ROUTE_SPAN
    {
        return Err(format!(
            "routing span ({}x{}x{}) exceeds maximum supported span ({MAX_ROUTE_SPAN})",
            max_x - min_x,
            max_y - min_y,
            max_z - min_z
        ));
    }
    Ok(())
}

pub fn route_net(
    obstacles_grid: &[u8],
    src: &[i32],
    dst: &[i32],
    label: &str,
    opts_json: &str,
) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    if src.len() < 3 || dst.len() < 3 {
        return Err("src and dst must each have 3 ints [x,y,z]".into());
    }
    let opts: Value = if opts_json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(opts_json).map_err(|e| format!("Invalid route opts JSON: {e}"))?
    };
    let support_spec = parse_support_block(&opts)?;
    let support_label = support_spec.label();
    let paint_floor = parse_paint_floor(&opts, &support_spec);
    let analog = parse_analog_mode(&opts);
    let bridge = parse_bridge_mode(&opts);
    let raw_waypoints = parse_waypoints(&opts)?;
    let grid = decode_nbg1(obstacles_grid)?;
    let mut ws = workspace_from_grid(&grid)?;
    let base_cells = ws.cells().clone();
    let raw_src = RPos::new(src[0], src[1], src[2]);
    let raw_dst = RPos::new(dst[0], dst[1], dst[2]);
    let mut check_pins = Vec::with_capacity(raw_waypoints.len() + 2);
    check_pins.push(raw_src);
    check_pins.push(raw_dst);
    check_pins.extend_from_slice(&raw_waypoints);
    validate_route_pins(&check_pins)?;
    let src_pos = resolve_terminal_pin(raw_src, raw_dst, true, &base_cells);
    let dst_pos = resolve_terminal_pin(raw_dst, raw_src, false, &base_cells);
    let empty_claimed = HashSet::new();
    let waypoints: Vec<RPos> = raw_waypoints
        .into_iter()
        .map(|w| nudge_waypoint_cell(&base_cells, w, &empty_claimed))
        .collect();

    let mut anchors = Vec::with_capacity(waypoints.len() + 2);
    anchors.push(src_pos);
    anchors.extend_from_slice(&waypoints);
    anchors.push(dst_pos);

    let router = configure_router(&anchors, &opts);
    let net_label = if label.trim().is_empty() {
        "net"
    } else {
        label.trim()
    };
    let friendly = [net_label.to_string()];

    if let Err((preflight_err, failed_pins)) = seed_pin_labels_and_check_spacing(
        &mut ws,
        &base_cells,
        &[src_pos],
        &[dst_pos],
        &[net_label.to_string()],
    ) {
        let delta = Nbg1Grid {
            origin: [0, 0, 0],
            size: [0, 0, 0],
            palette: Vec::new(),
            blocks: Vec::new(),
            meta_json: json!({
                "routed": false,
                "label": net_label,
                "supportBlock": support_label,
                "paintFloor": paint_floor,
                "analog": analog,
                "bridge": bridge,
                "waypointsUsed": waypoints.len(),
                "error": preflight_err,
                "failedPins": failed_pins_json(&failed_pins),
                "blocksPlaced": 0,
                "wireLength": 0,
                "repeaters": 0,
                "delayTicks": 0,
                "drcViolations": [],
                "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
            })
            .to_string(),
        };
        return encode_nbg1(&delta);
    }

    let mut full_path: Vec<RPos> = Vec::new();
    let mut route_err: Option<(RouteError, RPos, RPos)> = None;
    for pair in anchors.windows(2) {
        let (leg_src, leg_dst) = (pair[0], pair[1]);
        if leg_src == leg_dst {
            stitch_path(&mut full_path, &[leg_src]);
            continue;
        }
        match router.route(&mut ws, leg_src, leg_dst, net_label, &friendly) {
            Ok(res) => stitch_path(&mut full_path, &res.path),
            Err(err) => {
                route_err = Some((err, leg_src, leg_dst));
                break;
            }
        }
    }

    match route_err {
        None => {
            let mut owners = HashMap::new();
            if analog {
                emit_analog_lane(&mut ws, &base_cells, &full_path, net_label, 0, &mut owners);
            } else {
                ensure_path_signal_continuity(&mut ws, &base_cells, &full_path);
            }
            record_path_support_ownership(
                &ws,
                &base_cells,
                &full_path,
                0,
                paint_floor,
                &mut owners,
            );
            apply_support_blocks(&mut ws, &base_cells, &support_spec, paint_floor, &owners);
            let (delay_rt, repeaters, _) = measure_lane_timing(&ws, &full_path, &base_cells);
            let violations = drc(&ws, &DrcOptions::default());
            let vs_json: Value = serde_json::from_str(&violations_json(&violations))
                .unwrap_or_else(|_| json!([]));
            let (mut delta, blocks_placed) = delta_grid_from_workspaces(&base_cells, &ws);
            delta.meta_json = json!({
                "routed": true,
                "label": net_label,
                "supportBlock": support_label,
                "paintFloor": paint_floor,
                "analog": analog,
                "bridge": bridge,
                "waypointsUsed": waypoints.len(),
                "blocksPlaced": blocks_placed,
                "wireLength": full_path.len(),
                "repeaters": repeaters,
                "delayTicks": delay_rt,
                "failedPins": [],
                "drcViolations": vs_json,
                "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
            })
            .to_string();
            encode_nbg1(&delta)
        }
        Some((err, l_src, l_dst)) => {
            let mut failed_pins = Vec::new();
            push_route_error_pins(&err, 0, l_src, l_dst, &mut failed_pins);
            let delta = Nbg1Grid {
                origin: [0, 0, 0],
                size: [0, 0, 0],
                palette: Vec::new(),
                blocks: Vec::new(),
                meta_json: json!({
                    "routed": false,
                    "label": net_label,
                    "supportBlock": support_label,
                    "paintFloor": paint_floor,
                    "analog": analog,
                    "bridge": bridge,
                    "waypointsUsed": waypoints.len(),
                    "error": format!("{err}"),
                    "failedPins": failed_pins_json(&failed_pins),
                    "blocksPlaced": 0,
                    "wireLength": 0,
                    "repeaters": 0,
                    "delayTicks": 0,
                    "drcViolations": [],
                    "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
                })
                .to_string(),
            };
            encode_nbg1(&delta)
        }
    }
}

pub fn route_bus(
    obstacles_grid: &[u8],
    src_pins: &[i32],
    dst_pins: &[i32],
    opts_json: &str,
) -> Result<Vec<u8>, String> {
    let t0 = Instant::now();
    if src_pins.len() != dst_pins.len() || !src_pins.len().is_multiple_of(3) || src_pins.is_empty() {
        return Err("srcPins and dstPins must have matching non-zero length divisible by 3".into());
    }
    let opts: Value = if opts_json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(opts_json).map_err(|e| format!("Invalid bus opts JSON: {e}"))?
    };
    let equalize = opts.get("equalize").and_then(Value::as_bool).unwrap_or(true);
    let anti_twist = opts
        .get("antiTwist")
        .or_else(|| opts.get("anti_twist"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let analog = parse_analog_mode(&opts);
    let bridge = parse_bridge_mode(&opts);
    let prefix = opts
        .get("prefix")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("bus");
    let support_spec = parse_support_block(&opts)?;
    let support_label = support_spec.label();
    let paint_floor = parse_paint_floor(&opts, &support_spec);
    let raw_waypoints = parse_waypoints(&opts)?;

    let bits = src_pins.len() / 3;
    let raw_srcs: Vec<RPos> = (0..bits)
        .map(|i| RPos::new(src_pins[i * 3], src_pins[i * 3 + 1], src_pins[i * 3 + 2]))
        .collect();
    let raw_dsts: Vec<RPos> = (0..bits)
        .map(|i| RPos::new(dst_pins[i * 3], dst_pins[i * 3 + 1], dst_pins[i * 3 + 2]))
        .collect();
    let mut check_pins = Vec::with_capacity(raw_srcs.len() + raw_dsts.len() + raw_waypoints.len());
    check_pins.extend_from_slice(&raw_srcs);
    check_pins.extend_from_slice(&raw_dsts);
    check_pins.extend_from_slice(&raw_waypoints);
    validate_route_pins(&check_pins)?;
    let labels: Vec<String> = (0..bits).map(|i| format!("{prefix}_{i}")).collect();

    let grid = decode_nbg1(obstacles_grid)?;
    let mut ws = workspace_from_grid(&grid)?;
    let base_cells = ws.cells().clone();

    let src_positions: Vec<RPos> = (0..bits)
        .map(|i| resolve_terminal_pin(raw_srcs[i], raw_dsts[i], true, &base_cells))
        .collect();
    let mut dst_positions: Vec<RPos> = (0..bits)
        .map(|i| resolve_terminal_pin(raw_dsts[i], raw_srcs[i], false, &base_cells))
        .collect();

    let twisted = detect_bus_twist(&src_positions, &dst_positions, &raw_waypoints);
    let mut untwisted = false;
    if twisted && anti_twist {
        dst_positions.reverse();
        untwisted = true;
    }

    // Instant pre-flight spacing & existing-wire short check before A*.
    if let Err((preflight_err, failed_pins)) = seed_pin_labels_and_check_spacing(
        &mut ws,
        &base_cells,
        &src_positions,
        &dst_positions,
        &labels,
    ) {
        let delta = Nbg1Grid {
            origin: [0, 0, 0],
            size: [0, 0, 0],
            palette: Vec::new(),
            blocks: Vec::new(),
            meta_json: json!({
                "bits": bits,
                "routedBits": 0,
                "failedBits": bits,
                "supportBlock": support_label,
                "paintFloor": paint_floor,
                "analog": analog,
                "bridge": bridge,
                "twisted": twisted,
                "untwisted": untwisted,
                "waypointsUsed": raw_waypoints.len(),
                "blocksPlaced": 0,
                "minDelayRt": 0,
                "maxDelayRt": 0,
                "skewRt": 0,
                "equalized": false,
                "error": preflight_err,
                "failedPins": failed_pins_json(&failed_pins),
                "lanes": [],
                "drcViolations": [],
                "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
            })
            .to_string(),
        };
        return encode_nbg1(&delta);
    }

    let bus_waypoints =
        compute_bus_waypoints(&src_positions, &dst_positions, &raw_waypoints, &base_cells);
    let mut all_pins = Vec::with_capacity(bits * (2 + bus_waypoints.len()) + raw_waypoints.len());
    all_pins.extend_from_slice(&src_positions);
    all_pins.extend_from_slice(&dst_positions);
    all_pins.extend_from_slice(&raw_waypoints);
    for layer in &bus_waypoints {
        all_pins.extend_from_slice(layer);
    }
    let router = configure_router(&all_pins, &opts);

    // When no manual waypoints were supplied and a tall head-on obstacle blocks
    // the direct corridor, auto-plan a zero-crossing split-flank / multi-deck
    // detour so wide buses (8-bit, 16-bit, ...) route cleanly in milliseconds!
    let auto_detour = if raw_waypoints.is_empty() {
        router.bounds.and_then(|bb| {
            plan_tall_obstacle_detour(&src_positions, &dst_positions, &base_cells, bb, bridge)
        })
    } else {
        None
    };

    let mut lane_paths: Vec<Vec<RPos>> = vec![Vec::new(); bits];
    let mut lane_ok: Vec<bool> = vec![true; bits];
    let mut lane_errors: Vec<Option<String>> = vec![None; bits];
    let mut failed_pins: Vec<FailedPin> = Vec::new();
    let mut support_owners: HashMap<RPos, usize> = HashMap::new();

    // Helper closure to execute one simultaneous leg for a set of (bit, leg_src, leg_dst).
    let mut run_leg = |leg_pairs: &[(usize, RPos, RPos)]| {
        let mut active_indices = Vec::new();
        let mut leg_nets = Vec::new();
        for &(i, leg_src, leg_dst) in leg_pairs {
            if !lane_ok[i] {
                continue;
            }
            if leg_src == leg_dst {
                stitch_path(&mut lane_paths[i], &[leg_src]);
                continue;
            }
            active_indices.push(i);
            leg_nets.push(NetRoute {
                src: leg_src,
                dsts: vec![leg_dst],
                label: labels[i].clone(),
                friendly: vec![labels[i].clone()],
            });
        }
        if leg_nets.is_empty() {
            return;
        }

        let mut leg_routed: Vec<(usize, Vec<RPos>)> = Vec::new();
        match router.route_all(&mut ws, &leg_nets) {
            Ok(results) => {
                for (&i, res) in active_indices.iter().zip(results) {
                    record_path_support_ownership(
                        &ws,
                        &base_cells,
                        &res.path,
                        i,
                        paint_floor,
                        &mut support_owners,
                    );
                    stitch_path(&mut lane_paths[i], &res.path);
                    leg_routed.push((i, res.path));
                }
            }
            Err(batch_err) => {
                let batch_msg = format!("{batch_err}");
                for (&i, net) in active_indices.iter().zip(leg_nets.iter()) {
                    match router.route(&mut ws, net.src, net.dsts[0], &net.label, &net.friendly) {
                        Ok(res) => {
                            record_path_support_ownership(
                                &ws,
                                &base_cells,
                                &res.path,
                                i,
                                paint_floor,
                                &mut support_owners,
                            );
                            stitch_path(&mut lane_paths[i], &res.path);
                            leg_routed.push((i, res.path));
                        }
                        Err(e) => {
                            push_route_error_pins(&e, i, net.src, net.dsts[0], &mut failed_pins);
                            lane_ok[i] = false;
                            lane_errors[i] = Some(format!("{e} (after {batch_msg})"));
                        }
                    }
                }
            }
        }
        assign_unclaimed_leg_supports(&ws, &base_cells, &leg_routed, &mut support_owners);
    };

    if let Some(deck_groups) = auto_detour {
        // Route deck by deck (Deck 0 planar first, then Deck 1+ above it).
        for group in &deck_groups {
            let max_legs = group
                .iter()
                .map(|(_, ch)| ch.len().saturating_sub(1))
                .max()
                .unwrap_or(0);
            for leg_idx in 0..max_legs {
                let mut pairs = Vec::with_capacity(group.len());
                for (bit, chain) in group {
                    if leg_idx + 1 < chain.len() {
                        pairs.push((*bit, chain[leg_idx], chain[leg_idx + 1]));
                    }
                }
                run_leg(&pairs);
            }
        }
    } else {
        let mut anchors: Vec<Vec<RPos>> = Vec::with_capacity(bus_waypoints.len() + 2);
        anchors.push(src_positions);
        anchors.extend(bus_waypoints);
        anchors.push(dst_positions);

        for pair in anchors.windows(2) {
            let pairs: Vec<(usize, RPos, RPos)> =
                (0..bits).map(|i| (i, pair[0][i], pair[1][i])).collect();
            run_leg(&pairs);
        }
    }

    // Post-stitch emission: analog zero-loss comparator conversion OR digital
    // multi-waypoint signal-strength continuity audit.
    for i in 0..bits {
        if lane_ok[i] && !lane_paths[i].is_empty() {
            if analog {
                emit_analog_lane(
                    &mut ws,
                    &base_cells,
                    &lane_paths[i],
                    &labels[i],
                    i,
                    &mut support_owners,
                );
            } else {
                ensure_path_signal_continuity(&mut ws, &base_cells, &lane_paths[i]);
            }
        }
    }

    // Measure per-lane delays and tunable repeaters across the full stitched path.
    struct LaneStat {
        bit: usize,
        label: String,
        delay_rt: u32,
        repeaters: usize,
        length: usize,
        ok: bool,
        error: Option<String>,
        tunable: Vec<RPos>,
    }

    let mut stats: Vec<LaneStat> = Vec::with_capacity(bits);
    for (i, label) in labels.iter().enumerate() {
        if lane_ok[i] && !lane_paths[i].is_empty() {
            let (delay_rt, repeaters, tunable) =
                measure_lane_timing(&ws, &lane_paths[i], &base_cells);
            stats.push(LaneStat {
                bit: i,
                label: label.clone(),
                delay_rt,
                repeaters,
                length: lane_paths[i].len(),
                ok: true,
                error: None,
                tunable,
            });
        } else {
            stats.push(LaneStat {
                bit: i,
                label: label.clone(),
                delay_rt: 0,
                repeaters: 0,
                length: 0,
                ok: false,
                error: lane_errors[i].clone(),
                tunable: Vec::new(),
            });
        }
    }

    // In-place repeater delay equalization:
    // 1. Round-robin existing tunable repeaters (1 -> 2 -> 3 -> 4 rt).
    // 2. If a short / 0-repeater lane still has a delay deficit, promote
    //    eligible straight flat interior dust cells into repeaters (1..4 rt)
    //    so every lane achieves true 0-tick skew.
    let mut equalized = false;
    let max_delay_target = stats
        .iter()
        .filter(|s| s.ok)
        .map(|s| s.delay_rt)
        .max()
        .unwrap_or(0);
    if equalize && max_delay_target > 0 {
        for s in &mut stats {
            if !s.ok || s.delay_rt >= max_delay_target {
                continue;
            }
            let mut deficit = max_delay_target - s.delay_rt;
            if analog {
                let added = equalize_analog_lane(&mut ws, &base_cells, &lane_paths[s.bit], &mut deficit);
                if added > 0 {
                    s.delay_rt += added;
                    s.repeaters += added as usize;
                    equalized = true;
                }
                continue;
            }
            // Phase 1: bump existing tunable repeaters.
            while deficit > 0 && !s.tunable.is_empty() {
                let mut progressed = false;
                for &rp in &s.tunable {
                    if deficit == 0 {
                        break;
                    }
                    let cur = ws.get(rp).map(rblocks::repeater_delay).unwrap_or(4) as u8;
                    if cur < 4 {
                        let next_str = set_repeater_delay_str(ws.get(rp).unwrap_or(""), cur + 1);
                        ws.force(rp, &next_str);
                        s.delay_rt += 1;
                        deficit -= 1;
                        progressed = true;
                        equalized = true;
                    }
                }
                if !progressed {
                    break;
                }
            }
            // Phase 2: promote straight interior dust cells into repeaters when needed.
            if deficit > 0 {
                let path = &lane_paths[s.bit];
                let mid = path.len() / 2;
                let mut candidates: Vec<(usize, &'static str)> = (1..path.len().saturating_sub(1))
                    .filter_map(|idx| {
                        can_promote_to_repeater(&ws, &base_cells, path, idx).map(|f| (idx, f))
                    })
                    .collect();
                // Prefer cells nearest the middle of the lane first.
                candidates.sort_by_key(|&(idx, _)| idx.abs_diff(mid));
                let mut promoted: Vec<usize> = Vec::new();
                for (idx, facing) in candidates {
                    if deficit == 0 {
                        break;
                    }
                    // Keep at least 1 dust block between newly promoted repeaters where possible,
                    // though adjacent collinear repeaters also work cleanly if deficit is large.
                    if promoted.iter().any(|&pidx| pidx.abs_diff(idx) == 1) && deficit <= 4 {
                        continue;
                    }
                    let add_rt = deficit.min(4) as u8;
                    ws.force(path[idx], &rblocks::repeater(facing, add_rt));
                    s.delay_rt += add_rt as u32;
                    s.repeaters += 1;
                    deficit -= add_rt as u32;
                    promoted.push(idx);
                    equalized = true;
                }
                // Second pass allowing adjacent repeaters if a huge deficit remains.
                if deficit > 0 {
                    for idx in 1..path.len().saturating_sub(1) {
                        if deficit == 0 {
                            break;
                        }
                        if let Some(facing) = can_promote_to_repeater(&ws, &base_cells, path, idx) {
                            let add_rt = deficit.min(4) as u8;
                            ws.force(path[idx], &rblocks::repeater(facing, add_rt));
                            s.delay_rt += add_rt as u32;
                            s.repeaters += 1;
                            deficit -= add_rt as u32;
                            equalized = true;
                        }
                    }
                }
            }
        }
    }

    apply_support_blocks(&mut ws, &base_cells, &support_spec, paint_floor, &support_owners);

    let ok_delays: Vec<u32> = stats.iter().filter(|s| s.ok).map(|s| s.delay_rt).collect();
    let min_delay_rt = ok_delays.iter().copied().min().unwrap_or(0);
    let max_delay_rt = ok_delays.iter().copied().max().unwrap_or(0);
    let skew_rt = max_delay_rt.saturating_sub(min_delay_rt);
    if equalize && !ok_delays.is_empty() && skew_rt == 0 {
        equalized = true;
    }

    let routed_bits = stats.iter().filter(|s| s.ok).count();
    let failed_bits = bits - routed_bits;

    let violations = drc(&ws, &DrcOptions::default());
    let vs_json: Value =
        serde_json::from_str(&violations_json(&violations)).unwrap_or_else(|_| json!([]));

    let lanes_json: Vec<Value> = stats
        .iter()
        .map(|s| {
            json!({
                "bit": s.bit,
                "label": s.label,
                "delayRt": s.delay_rt,
                "repeaters": s.repeaters,
                "length": s.length,
                "ok": s.ok,
                "error": s.error,
            })
        })
        .collect();

    let (mut delta, blocks_placed) = delta_grid_from_workspaces(&base_cells, &ws);
    delta.meta_json = json!({
        "bits": bits,
        "routedBits": routed_bits,
        "failedBits": failed_bits,
        "supportBlock": support_label,
        "paintFloor": paint_floor,
        "analog": analog,
        "bridge": bridge,
        "twisted": twisted,
        "untwisted": untwisted,
        "waypointsUsed": raw_waypoints.len(),
        "blocksPlaced": blocks_placed,
        "minDelayRt": min_delay_rt,
        "maxDelayRt": max_delay_rt,
        "skewRt": skew_rt,
        "equalized": equalized,
        "failedPins": failed_pins_json(&failed_pins),
        "lanes": lanes_json,
        "drcViolations": vs_json,
        "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
    })
    .to_string();
    encode_nbg1(&delta)
}

pub fn run_drc(grid_bytes: &[u8]) -> Result<String, String> {
    let t0 = Instant::now();
    let schem = schematic_from_nbg1_bytes(grid_bytes, "drc")?;
    let vs = drc_schematic(&schem, &DrcOptions::default());
    let vs_json: Value = serde_json::from_str(&violations_json(&vs)).unwrap_or_else(|_| json!([]));
    Ok(json!({
        "count": vs.len(),
        "elapsedMs": t0.elapsed().as_secs_f64() * 1000.0,
        "violations": vs_json,
    })
    .to_string())
}

// ============================================================================
// JNI Entrypoints for `io.schemat.nucleation.tick.NucleationCoreBridge`
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativePing<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jint {
    1
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeLoadSchematic<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = read_jstring(env, &path).and_then(|p| load_schematic_path(&p));
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeLoadSchematicBytes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    raw_bytes: JByteArray<'local>,
    filename: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let bytes = read_jbytes(env, &raw_bytes)?;
            let name = read_jstring(env, &filename)?;
            load_schematic_bytes(&bytes, &name)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeSaveSchematic<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
    path: JString<'local>,
    format: JString<'local>,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let bytes = read_jbytes(env, &grid_bytes)?;
            let p = read_jstring(env, &path)?;
            let f = read_jstring(env, &format)?;
            save_schematic_path(&bytes, &p, &f)
        })();
        to_jstring(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeExportSchematicBytes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
    format: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let bytes = read_jbytes(env, &grid_bytes)?;
            let f = read_jstring(env, &format)?;
            export_schematic_bytes(&bytes, &f)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeNormalizeGrid<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
    preset: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let bytes = read_jbytes(env, &grid_bytes)?;
            let p = read_jstring(env, &preset)?;
            normalize_grid(&bytes, &p)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeGenerateSdf<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    expr: JString<'local>,
    bounds_min_max: JIntArray<'local>,
    material_json: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let e = read_jstring(env, &expr)?;
            let b = read_jints(env, &bounds_min_max)?;
            let m = read_jstring(env, &material_json)?;
            generate_sdf(&e, if b.is_empty() { None } else { Some(&b) }, &m)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeGenerateShape<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    spec_json: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = read_jstring(env, &spec_json).and_then(|s| generate_shape(&s));
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeVoxelizeMesh<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
    size: jfloat,
    palette: JString<'local>,
    solid_override: JString<'local>,
    shell: jfloat,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let p = read_jstring(env, &path)?;
            let pal = read_jstring(env, &palette)?;
            let so = read_jstring(env, &solid_override)?;
            voxelize_mesh_path(&p, size, &pal, &so, shell)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeVoxelizeMeshBytes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    mesh_bytes: JByteArray<'local>,
    ext: JString<'local>,
    size: jfloat,
    palette: JString<'local>,
    solid_override: JString<'local>,
    shell: jfloat,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let mb = read_jbytes(env, &mesh_bytes)?;
            let e = read_jstring(env, &ext)?;
            let pal = read_jstring(env, &palette)?;
            let so = read_jstring(env, &solid_override)?;
            voxelize_mesh_bytes(&mb, &e, size, &pal, &so, shell)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeExportMeshBytes<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
    format: JString<'local>,
    opts_json: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let bytes = read_jbytes(env, &grid_bytes)?;
            let fmt = read_jstring(env, &format)?;
            let opts = read_jstring(env, &opts_json)?;
            export_mesh_bytes(&bytes, &fmt, &opts)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeBlockInfo<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    block_id: JString<'local>,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        let res = read_jstring(env, &block_id).and_then(|id| block_info(&id));
        to_jstring(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativePaletteGradient<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    from_spec: JString<'local>,
    to_spec: JString<'local>,
    steps: jint,
    palette_name: JString<'local>,
    distinct_ramp: jboolean,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let from_s = read_jstring(env, &from_spec)?;
            let to_s = read_jstring(env, &to_spec)?;
            let pal = read_jstring(env, &palette_name)?;
            if steps <= 0 || (steps as usize) > MAX_GRADIENT_STEPS {
                return Err(format!(
                    "steps must be in 1..={MAX_GRADIENT_STEPS} (got {steps})"
                ));
            }
            palette_gradient(&from_s, &to_s, steps as usize, &pal, distinct_ramp == JNI_TRUE)
        })();
        to_jstring(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeRecolorGrid<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
    target_palette: JString<'local>,
    mode: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let bytes = read_jbytes(env, &grid_bytes)?;
            let pal = read_jstring(env, &target_palette)?;
            let m = read_jstring(env, &mode)?;
            recolor_grid(&bytes, &pal, &m)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeDetectAutoStack<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        let res = read_jbytes(env, &grid_bytes).and_then(|b| detect_autostack(&b));
        to_jstring(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeResizeAutoStack<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
    structure_json: JString<'local>,
    units: JIntArray<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let bytes = read_jbytes(env, &grid_bytes)?;
            let st = read_jstring(env, &structure_json)?;
            let u = read_jints(env, &units)?;
            resize_autostack(&bytes, &st, &u)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeDiffGrids<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_a_bytes: JByteArray<'local>,
    grid_b_bytes: JByteArray<'local>,
    preset: JString<'local>,
    identity: jboolean,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let a = read_jbytes(env, &grid_a_bytes)?;
            let b = read_jbytes(env, &grid_b_bytes)?;
            let p = read_jstring(env, &preset)?;
            diff_grids(&a, &b, &p, identity == JNI_TRUE)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeInspectGrid<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        let res = read_jbytes(env, &grid_bytes).and_then(|b| inspect_grid(&b));
        to_jstring(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeRouteNet<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    obstacles_grid: JByteArray<'local>,
    src: JIntArray<'local>,
    dst: JIntArray<'local>,
    label: JString<'local>,
    opts_json: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let obs = read_jbytes(env, &obstacles_grid)?;
            let s = read_jints(env, &src)?;
            let d = read_jints(env, &dst)?;
            let lbl = read_jstring(env, &label)?;
            let opts = read_jstring(env, &opts_json)?;
            route_net(&obs, &s, &d, &lbl, &opts)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeRouteBus<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    obstacles_grid: JByteArray<'local>,
    src_pins: JIntArray<'local>,
    dst_pins: JIntArray<'local>,
    opts_json: JString<'local>,
) -> JByteArray<'local> {
    catch_panic(&mut env, |env| {
        let res = (|| {
            let obs = read_jbytes(env, &obstacles_grid)?;
            let sp = read_jints(env, &src_pins)?;
            let dp = read_jints(env, &dst_pins)?;
            let opts = read_jstring(env, &opts_json)?;
            route_bus(&obs, &sp, &dp, &opts)
        })();
        to_jbytes(env, res)
    })
}

#[no_mangle]
pub extern "system" fn Java_io_schemat_nucleation_tick_NucleationCoreBridge_nativeRunDrc<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    grid_bytes: JByteArray<'local>,
) -> JString<'local> {
    catch_panic(&mut env, |env| {
        let res = read_jbytes(env, &grid_bytes).and_then(|b| run_drc(&b));
        to_jstring(env, res)
    })
}

// ============================================================================
// End-to-end Unit Tests (all 6 pillars)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_grid_bytes() -> Vec<u8> {
        encode_nbg1(&Nbg1Grid {
            origin: [0, 0, 0],
            size: [0, 0, 0],
            palette: Vec::new(),
            blocks: Vec::new(),
            meta_json: "{}".to_string(),
        })
        .unwrap()
    }

    #[test]
    fn nbg1_roundtrip_preserves_all_fields() {
        let grid = Nbg1Grid {
            origin: [-10, 64, 5],
            size: [4, 3, 2],
            palette: vec![
                "minecraft:stone".to_string(),
                "minecraft:repeater[delay=2,facing=east,locked=false,powered=false]".to_string(),
            ],
            blocks: vec![[0, 0, 0, 0], [3, 2, 1, 1]],
            meta_json: r#"{"ok":true,"note":"nbg1"}"#.to_string(),
        };
        let encoded = encode_nbg1(&grid).unwrap();
        assert_eq!(&encoded[0..4], b"NBG1");
        let decoded = decode_nbg1(&encoded).unwrap();
        assert_eq!(decoded, grid);
    }

    #[test]
    fn pillar1_schematic_io_and_normalize() {
        let shape_bytes = generate_shape(
            r#"{"shape":"cuboid","min":[0,0,0],"max":[3,2,3],"block":"minecraft:stone"}"#,
        )
        .unwrap();
        let schem_bytes = export_schematic_bytes(&shape_bytes, "schem").unwrap();
        assert!(!schem_bytes.is_empty());
        let reloaded_schem = load_schematic_bytes(&schem_bytes, "test.schem").unwrap();
        let decoded_schem = decode_nbg1(&reloaded_schem).unwrap();
        assert_eq!(decoded_schem.blocks.len(), 4 * 3 * 4);
        let meta: Value = serde_json::from_str(&decoded_schem.meta_json).unwrap();
        assert_eq!(meta["format"], "schematic");

        let lite_bytes = export_schematic_bytes(&shape_bytes, "litematic").unwrap();
        let reloaded_lite = load_schematic_bytes(&lite_bytes, "test.litematic").unwrap();
        let decoded_lite = decode_nbg1(&reloaded_lite).unwrap();
        assert_eq!(decoded_lite.blocks.len(), 48);

        let norm = normalize_grid(&reloaded_schem, "canonical").unwrap();
        let norm_grid = decode_nbg1(&norm).unwrap();
        assert_eq!(norm_grid.blocks.len(), 48);
        let norm_meta: Value = serde_json::from_str(&norm_grid.meta_json).unwrap();
        assert_eq!(norm_meta["preset"], "canonical");
    }

    #[test]
    fn pillar2_sdf_and_shapes() {
        let sdf_bytes = generate_sdf(
            "sphere(vec3(x, y, z), 3.0)",
            Some(&[-4, -4, -4, 4, 4, 4]),
            "stone,deepslate,magma_block",
        )
        .unwrap();
        let sdf_grid = decode_nbg1(&sdf_bytes).unwrap();
        assert!(!sdf_grid.blocks.is_empty());
        let meta: Value = serde_json::from_str(&sdf_grid.meta_json).unwrap();
        assert_eq!(meta["blocks"].as_u64().unwrap(), sdf_grid.blocks.len() as u64);

        let layered_bytes = generate_sdf(
            "length(vec3(x, y, z)) - 3.5",
            Some(&[-5, -5, -5, 5, 5, 5]),
            r#"{"layers":[{"exposed_top":true,"block":"grass_block"},{"max_y":-1,"block":"deepslate"}],"default":"stone"}"#,
        )
        .unwrap();
        assert!(!decode_nbg1(&layered_bytes).unwrap().blocks.is_empty());

        let shaped_bytes = generate_shape(
            r#"{"shape":"sphere","center":[0,0,0],"radius":4,"hollow":1,"brush":{"kind":"shaded","rgb":[200,120,80],"palette":"terracotta"}}"#,
        )
        .unwrap();
        let shaped = decode_nbg1(&shaped_bytes).unwrap();
        assert!(!shaped.blocks.is_empty());
    }

    #[test]
    fn pillar3_voxelize_obj_and_export_glb() {
        let obj = "\
v 0 0 0\n\
v 1 0 0\n\
v 1 1 0\n\
v 0 1 0\n\
v 0 0 1\n\
v 1 0 1\n\
v 1 1 1\n\
v 0 1 1\n\
f 1 2 3\n\
f 1 3 4\n\
f 5 6 7\n\
f 5 7 8\n\
f 1 5 8\n\
f 1 8 4\n\
f 2 6 7\n\
f 2 7 3\n\
f 1 2 6\n\
f 1 6 5\n\
f 4 3 7\n\
f 4 7 8\n";
        let vox = voxelize_mesh_bytes(obj.as_bytes(), "obj", 6.0, "solid", "stone", 1.0).unwrap();
        let vox_grid = decode_nbg1(&vox).unwrap();
        assert!(!vox_grid.blocks.is_empty());

        let glb = export_mesh_bytes(&vox, "glb", "{}").unwrap();
        assert!(glb.len() > 12);
        assert_eq!(&glb[0..4], b"glTF");
    }

    #[test]
    fn pillar4_blockpedia_gradient_and_recolor() {
        let info_str = block_info("repeater").unwrap();
        let info: Value = serde_json::from_str(&info_str).unwrap();
        assert_eq!(info["id"], "minecraft:repeater");
        assert!(info["properties"].get("delay").is_some());

        let grad_str =
            palette_gradient("orange_terracotta", "#2244AA", 5, "concrete", true).unwrap();
        let grad: Value = serde_json::from_str(&grad_str).unwrap();
        assert_eq!(grad["steps"], 5);
        assert_eq!(grad["blocks"].as_array().unwrap().len(), 5);

        let grid = encode_nbg1(&Nbg1Grid {
            origin: [0, 0, 0],
            size: [2, 1, 1],
            palette: vec![
                "minecraft:stone".to_string(),
                "minecraft:repeater[delay=1,facing=east,locked=false,powered=false]".to_string(),
            ],
            blocks: vec![[0, 0, 0, 0], [1, 0, 0, 1]],
            meta_json: "{}".to_string(),
        })
        .unwrap();
        let recolored = recolor_grid(&grid, "wool", "structures").unwrap();
        let rc_grid = decode_nbg1(&recolored).unwrap();
        assert_eq!(rc_grid.blocks.len(), 2);
        assert!(rc_grid.palette[1].starts_with("minecraft:repeater"));
        assert!(rc_grid.palette[0].contains("wool"));
    }

    #[test]
    fn pillar5_autostack_1d_2d_diff_and_inspect() {
        // 1D bar repeating along X with period 2 (6 units -> 10 units).
        let mut bar = UniversalSchematic::new("bar".into());
        let stone = BlockState::new("minecraft:stone");
        let glass = BlockState::new("minecraft:glass");
        for i in 0..6 {
            let x = i * 2;
            bar.set_block(x, 0, 0, &stone);
            bar.set_block(x + 1, 0, 0, &glass);
        }
        let bar_bytes = encode_schematic_with_meta(&bar, json!({})).unwrap();
        let det_json = detect_autostack(&bar_bytes).unwrap();
        let det: Value = serde_json::from_str(&det_json).unwrap();
        let st0 = &det["structures"][0];
        assert_eq!(st0["mode"], "1d");
        assert_eq!(st0["currentUnits"][0], 6);

        let resized_bytes =
            resize_autostack(&bar_bytes, st0["structureJson"].as_str().unwrap(), &[10]).unwrap();
        let resized = decode_nbg1(&resized_bytes).unwrap();
        assert_eq!(resized.blocks.len(), 20);

        // 2D tiling (4x4 -> 3x5 units).
        let mut screen = UniversalSchematic::new("screen".into());
        for y in 0..8 {
            for z in 0..8 {
                let b = if y % 2 == 0 && z % 2 == 0 {
                    &stone
                } else {
                    &glass
                };
                screen.set_block(0, y, z, b);
            }
        }
        let scr_bytes = encode_schematic_with_meta(&screen, json!({})).unwrap();
        let sdet: Value = serde_json::from_str(&detect_autostack(&scr_bytes).unwrap()).unwrap();
        assert_eq!(sdet["structures"][0]["mode"], "2d");
        let scr_resized = resize_autostack(&scr_bytes, "", &[3, 5]).unwrap();
        assert_eq!(decode_nbg1(&scr_resized).unwrap().blocks.len(), 3 * 5 * 4);

        // Diff + inspect.
        let diff_bytes = diff_grids(&bar_bytes, &resized_bytes, "exact", true).unwrap();
        let dg = decode_nbg1(&diff_bytes).unwrap();
        let dmeta: Value = serde_json::from_str(&dg.meta_json).unwrap();
        assert_eq!(dmeta["added"].as_u64().unwrap(), 8);

        let insp: Value = serde_json::from_str(&inspect_grid(&bar_bytes).unwrap()).unwrap();
        assert_eq!(insp["blocks"], 12);
        assert_eq!(insp["connectedComponents"], 1);
    }

    #[test]
    fn pillar6_autobus_equalization_and_drc() {
        let obs = empty_grid_bytes();
        // 4 parallel lanes spaced 2 apart in Z (zero-crosstalk corridor), staggered lengths so equalization engages.
        let src_pins = [0, 1, 0, 0, 1, 2, 0, 1, 4, 0, 1, 6];
        let dst_pins = [10, 1, 0, 14, 1, 2, 18, 1, 4, 22, 1, 6];
        let bus_bytes =
            route_bus(&obs, &src_pins, &dst_pins, r#"{"equalize":true,"margin":6,"prefix":"d"}"#)
                .unwrap();
        let bus = decode_nbg1(&bus_bytes).unwrap();
        let meta: Value = serde_json::from_str(&bus.meta_json).unwrap();
        assert_eq!(meta["bits"], 4, "meta={meta}");
        assert_eq!(meta["routedBits"], 4, "meta={meta}");
        assert_eq!(meta["failedBits"], 0, "meta={meta}");
        assert!(meta["blocksPlaced"].as_u64().unwrap() > 0);
        assert!(
            meta["skewRt"].as_u64().unwrap() <= 1,
            "expected equalized skew <= 1, got {meta}"
        );
        assert!(
            meta["drcViolations"].as_array().unwrap().is_empty(),
            "unexpected DRC violations: {meta}"
        );

        let drc_res: Value = serde_json::from_str(&run_drc(&bus_bytes).unwrap()).unwrap();
        assert_eq!(drc_res["count"], 0, "drc={drc_res}");

        let net_bytes = route_net(&obs, &[0, 1, 0], &[8, 1, 0], "clk", "{}").unwrap();
        let net = decode_nbg1(&net_bytes).unwrap();
        let nmeta: Value = serde_json::from_str(&net.meta_json).unwrap();
        assert_eq!(nmeta["routed"], true, "nmeta={nmeta}");
        assert!(nmeta["blocksPlaced"].as_u64().unwrap() > 0);
    }

    #[test]
    fn route_net_with_waypoints_and_custom_support_block() {
        let obs = empty_grid_bytes();
        // L-bend forced far outside the direct [0..8, 0..0] corridor via waypoint (0, 1, 10).
        let opts = r#"{"waypoints":[[0,1,10]],"supportBlock":"minecraft:white_concrete","margin":6}"#;
        let net_bytes = route_net(&obs, &[0, 1, 0], &[8, 1, 10], "lnet", opts).unwrap();
        let net = decode_nbg1(&net_bytes).unwrap();
        let meta: Value = serde_json::from_str(&net.meta_json).unwrap();
        assert_eq!(meta["routed"], true, "meta={meta}");
        assert_eq!(meta["supportBlock"], "minecraft:white_concrete", "meta={meta}");
        assert_eq!(meta["waypointsUsed"], 1, "meta={meta}");
        assert!(
            meta["drcViolations"].as_array().unwrap().is_empty(),
            "unexpected DRC violations: {meta}"
        );

        let mut cells: HashMap<(i32, i32, i32), &str> = HashMap::new();
        for b in &net.blocks {
            let pos = (net.origin[0] + b[0], net.origin[1] + b[1], net.origin[2] + b[2]);
            cells.insert(pos, net.palette[b[3] as usize].as_str());
        }
        assert!(
            cells.values().any(|&id| id == "minecraft:white_concrete"),
            "expected white_concrete support blocks, palette={:?}",
            net.palette
        );
        assert!(
            cells.get(&(0, 1, 10)).is_some_and(|id| rblocks::is_dust(id)),
            "expected route to pass through waypoint (0,1,10)"
        );
        assert_eq!(cells.get(&(0, 0, 10)).copied(), Some("minecraft:white_concrete"));
    }

    #[test]
    fn route_bus_with_waypoints_and_wool_lanes() {
        let obs = empty_grid_bytes();
        // 4-bit bus routed around a U-bend (two waypoints) with wool lane coloring and equalization.
        let src_pins = [0, 1, 0, 0, 1, 2, 0, 1, 4, 0, 1, 6];
        let dst_pins = [0, 1, 22, 0, 1, 20, 0, 1, 18, 0, 1, 16];
        let opts = r#"{"waypoints":[[14,1,3],[14,1,19]],"supportBlock":"wool","equalize":true,"margin":8,"prefix":"u"}"#;
        let bus_bytes = route_bus(&obs, &src_pins, &dst_pins, opts).unwrap();
        let bus = decode_nbg1(&bus_bytes).unwrap();
        let meta: Value = serde_json::from_str(&bus.meta_json).unwrap();
        assert_eq!(meta["bits"], 4, "meta={meta}");
        assert_eq!(meta["routedBits"], 4, "meta={meta}");
        assert_eq!(meta["failedBits"], 0, "meta={meta}");
        assert_eq!(meta["supportBlock"], "wool", "meta={meta}");
        assert_eq!(meta["waypointsUsed"], 2, "meta={meta}");
        assert_eq!(meta["skewRt"], 0, "expected 0 skew around U-bend, meta={meta}");
        assert!(
            meta["drcViolations"].as_array().unwrap().is_empty(),
            "unexpected DRC violations: {meta}"
        );

        let wool_colors: HashSet<&str> = bus
            .palette
            .iter()
            .map(String::as_str)
            .filter(|id| id.ends_with("_wool"))
            .collect();
        assert_eq!(
            wool_colors.len(),
            4,
            "expected 4 distinct wool lane colors, palette={:?}",
            bus.palette
        );
        let drc_res: Value = serde_json::from_str(&run_drc(&bus_bytes).unwrap()).unwrap();
        assert_eq!(drc_res["count"], 0, "drc={drc_res}");
    }

    /// Build raw NBG1 bytes without going through `encode_nbg1` validation so
    /// tests can craft hostile headers (negative/huge sizes, impossible counts).
    fn craft_raw_nbg1(
        origin: [i32; 3],
        size: [i32; 3],
        pal_len_override: Option<u32>,
        palette: &[&str],
        block_count_override: Option<u32>,
        blocks: &[[i32; 4]],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(NBG1_MAGIC);
        for v in origin {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in size {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let pal_len = pal_len_override.unwrap_or(palette.len() as u32);
        out.extend_from_slice(&pal_len.to_le_bytes());
        for s in palette {
            out.extend_from_slice(&(s.len() as u16).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        let blk_len = block_count_override.unwrap_or(blocks.len() as u32);
        out.extend_from_slice(&blk_len.to_le_bytes());
        for b in blocks {
            out.extend_from_slice(&b[0].to_le_bytes());
            out.extend_from_slice(&b[1].to_le_bytes());
            out.extend_from_slice(&b[2].to_le_bytes());
            out.extend_from_slice(&(b[3] as u32).to_le_bytes());
        }
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(b"{}");
        out
    }

    #[test]
    fn hostile_schematic_from_grid_rejects_stray_offsets_sparse_oom_and_overflow() {
        // 1. One stray far-away offset in a 2-block grid (small header, huge block offset).
        let stray_grid = Nbg1Grid {
            origin: [0, 0, 0],
            size: [2, 1, 1],
            palette: vec!["minecraft:stone".to_string()],
            blocks: vec![[0, 0, 0, 0], [1_000_000, 0, 0, 0]],
            meta_json: "{}".to_string(),
        };
        let err = schematic_from_grid(&stray_grid, "stray").unwrap_err();
        assert!(
            err.contains("exceeds max axis limit"),
            "unexpected stray-offset error: {err}"
        );
        // Same hostile payload through wire entrypoints must also fail cleanly without OOM.
        let stray_bytes = encode_nbg1(&stray_grid).unwrap();
        assert!(inspect_grid(&stray_bytes).is_err());
        assert!(export_schematic_bytes(&stray_bytes, "schem").is_err());
        assert!(normalize_grid(&stray_bytes, "canonical").is_err());
        assert!(detect_autostack(&stray_bytes).is_err());

        // 2. Sparse volume bomb: 2 blocks within single-axis limit (300^3 = 27.27M voxels for 2 blocks).
        let sparse_bomb = Nbg1Grid {
            origin: [0, 0, 0],
            size: [1, 1, 1],
            palette: vec!["minecraft:stone".to_string()],
            blocks: vec![[0, 0, 0, 0], [300, 300, 300, 0]],
            meta_json: "{}".to_string(),
        };
        let err2 = schematic_from_grid(&sparse_bomb, "sparse_bomb").unwrap_err();
        assert!(
            err2.contains("too sparse"),
            "unexpected sparse-bomb error: {err2}"
        );

        // 3. Coordinate arithmetic overflow (origin + dx > i32::MAX).
        let overflow_grid = Nbg1Grid {
            origin: [i32::MAX - 2, 0, 0],
            size: [1, 1, 1],
            palette: vec!["minecraft:stone".to_string()],
            blocks: vec![[10, 0, 0, 0]],
            meta_json: "{}".to_string(),
        };
        let err3 = schematic_from_grid(&overflow_grid, "overflow").unwrap_err();
        assert!(
            err3.contains("overflows i32"),
            "unexpected overflow error: {err3}"
        );
        // workspace_from_grid must reject the same i32 overflow cleanly too.
        assert!(workspace_from_grid(&overflow_grid).is_err());
    }

    #[test]
    fn hostile_inspect_grid_rejects_bad_headers_and_handles_sparse_fast() {
        // 1. Huge header dimensions that would overflow u64 volume or spin iter_bounds.
        let huge_hdr = craft_raw_nbg1(
            [0, 0, 0],
            [i32::MAX, i32::MAX, i32::MAX],
            None,
            &["minecraft:stone"],
            None,
            &[[0, 0, 0, 0]],
        );
        let t0 = Instant::now();
        let err_huge = inspect_grid(&huge_hdr).unwrap_err();
        assert!(t0.elapsed().as_millis() < 100);
        assert!(
            err_huge.contains("out of allowed range"),
            "unexpected huge-header error: {err_huge}"
        );

        // 2. Negative header dimensions.
        let neg_hdr = craft_raw_nbg1(
            [0, 0, 0],
            [-5, 1, 1],
            None,
            &["minecraft:stone"],
            None,
            &[[0, 0, 0, 0]],
        );
        assert!(inspect_grid(&neg_hdr).unwrap_err().contains("out of allowed range"));

        // 3. Volume > MAX_NBG1_VOLUME while each individual axis is <= MAX_NBG1_AXIS (512^3 = 134M).
        let big_vol_hdr = craft_raw_nbg1(
            [0, 0, 0],
            [512, 512, 512],
            None,
            &["minecraft:stone"],
            None,
            &[[0, 0, 0, 0]],
        );
        assert!(
            inspect_grid(&big_vol_hdr)
                .unwrap_err()
                .contains("header volume")
        );

        // 4. Origin + size overflow.
        let origin_ovf = craft_raw_nbg1(
            [i32::MAX - 2, 0, 0],
            [10, 1, 1],
            None,
            &["minecraft:stone"],
            None,
            &[[0, 0, 0, 0]],
        );
        assert!(inspect_grid(&origin_ovf).unwrap_err().contains("overflows i32"));

        // 5. Hostile palette count on tiny buffer (must fail before allocation).
        let huge_pal = craft_raw_nbg1([0, 0, 0], [1, 1, 1], Some(u32::MAX), &[], Some(0), &[]);
        assert!(
            decode_nbg1(&huge_pal)
                .unwrap_err()
                .contains("palette length")
        );
        let over_buf_pal = craft_raw_nbg1([0, 0, 0], [1, 1, 1], Some(5_000), &[], Some(0), &[]);
        assert!(
            decode_nbg1(&over_buf_pal)
                .unwrap_err()
                .contains("remaining payload bytes")
        );

        // 6. Hostile block count exceeding actual buffer length.
        let huge_blks = craft_raw_nbg1(
            [0, 0, 0],
            [1, 1, 1],
            None,
            &["minecraft:stone"],
            Some(1_000_000),
            &[],
        );
        assert!(decode_nbg1(&huge_blks).is_err());

        // 7. Valid long sparse grid (4096 x 1 x 1, 3 blocks in 2 face-connected components)
        //    must inspect in milliseconds with exact component count.
        let sparse_valid = encode_nbg1(&Nbg1Grid {
            origin: [0, 64, 0],
            size: [4096, 1, 1],
            palette: vec!["minecraft:stone".to_string()],
            blocks: vec![[0, 0, 0, 0], [1, 0, 0, 0], [4095, 0, 0, 0]],
            meta_json: "{}".to_string(),
        })
        .unwrap();
        let t1 = Instant::now();
        let insp: Value = serde_json::from_str(&inspect_grid(&sparse_valid).unwrap()).unwrap();
        assert!(t1.elapsed().as_millis() < 200, "sparse inspect took too long");
        assert_eq!(insp["blocks"], 3);
        assert_eq!(insp["connectedComponents"], 2);
    }

    #[test]
    fn hostile_palette_gradient_caps_step_count() {
        // Zero steps rejected.
        assert!(palette_gradient("stone", "white_wool", 0, "solid", false).is_err());
        // Excessive step counts rejected instantaneously with clean error.
        let err_over =
            palette_gradient("stone", "white_wool", MAX_GRADIENT_STEPS + 1, "solid", false)
                .unwrap_err();
        assert!(
            err_over.contains(&format!("1..={MAX_GRADIENT_STEPS}")),
            "unexpected error: {err_over}"
        );
        let t0 = Instant::now();
        assert!(palette_gradient("stone", "white_wool", 1_000_000, "solid", true).is_err());
        assert!(palette_gradient("stone", "white_wool", usize::MAX, "solid", false).is_err());
        assert!(t0.elapsed().as_millis() < 50);

        // Valid boundaries (1, 24, MAX_GRADIENT_STEPS) all succeed.
        for &n in &[1usize, 24, MAX_GRADIENT_STEPS] {
            let res: Value = serde_json::from_str(
                &palette_gradient("#FF0000", "#0000FF", n, "wool", false).unwrap(),
            )
            .unwrap();
            assert_eq!(res["steps"], n);
            assert_eq!(res["blocks"].as_array().unwrap().len(), n);
        }
    }
}
