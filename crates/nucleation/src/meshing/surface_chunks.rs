//! Surface-only, chunk-streaming mesher with uniform-chunk skipping,
//! cross-chunk neighbor culling, AO-exact greedy meshing for full opaque cubes,
//! and compact 20-byte GPU vertices with `u16` indices.
//!
//! Designed so memory is proportional to the *visible surface of one chunk*,
//! never to the schematic's volume:
//! - Uniform 16³ chunks surrounded by opaque (or same-group transparent)
//!   neighbors are skipped in O(1) without touching a single block.
//! - Simple full opaque cubes (stone, concrete, planks, dirt, ...) are
//!   greedy-meshed directly from a reused 34³ L1-cache local apron into
//!   compact interleaved vertices referencing one shared global `TextureAtlas`.
//! - Any 16³ sub-chunk containing non-cube, transparent, cutout, rotated,
//!   block-entity, or entity geometry delegates only its exposed blocks (plus
//!   a 1-block neighbor apron) to `schematic-mesher` using the same shared
//!   global atlas, discarding apron faces so chunk seams are invisible.
//! - Optional `lod_step > 1` produces a coarse downsampled shell so huge or
//!   high-entropy noisy builds degrade gracefully within a strict memory budget.

use rustc_hash::FxHashMap;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

use schematic_mesher::{
    mesher::entity::detect_block_entity,
    mesher::face_culler::{get_ao_neighbors, vertex_ao},
    mesher::liquid::{is_waterlogged, FluidState},
    resolver::{ModelResolver, StateResolver},
    AtlasBuilder, AtlasRegion, BlockPosition as MesherBlockPosition, BlockSource,
    BoundingBox as MesherBoundingBox, Direction, InputBlock, MeshLayer, Mesher, MesherConfig,
    ResourcePack, TextureAtlas,
};

use crate::region_storage::ChunkRef;
use crate::{BlockState, Region, UniversalSchematic};

use super::{
    block_state_to_input_block, entity_to_input_block, player_heads, MeshBlock, MeshConfig,
    MeshError, ResourcePackSource, Result,
};

/// 20-byte interleaved GPU vertex for hardware WebGL2 / streaming viewers.
///
/// Layout (naturally 4-byte aligned):
/// - `pos`: chunk-local position quantized by `chunk.pos_scale` relative to `chunk.origin`
/// - `tile_id`: `0` = direct atlas UV (`uv / 65535.0`); `1..=N` = 1-based index into
///   the shared `tile_rects` table for greedy-tiled UV (`uv / 1024.0`, wrapped via `fract`)
/// - `normal`: signed normalized `snorm8` XYZ normal (4th byte reserved/0)
/// - `color`: unsigned normalized `unorm8` RGBA (biome tint × baked corner AO)
/// - `uv`: `u16` UV pair (`[0..65535]` direct atlas, or `[0..32*1024]` greedy tile repeats)
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "rendering", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct CompactVertex {
    pub pos: [i16; 3],
    pub tile_id: u16,
    pub normal: [i8; 4],
    pub color: [u8; 4],
    pub uv: [u16; 2],
}

/// One draw batch guaranteed to have `vertices.len() <= 65_535` so `u16` indices always fit.
#[derive(Clone, Debug, Default)]
pub struct CompactBatch {
    pub vertices: Vec<CompactVertex>,
    pub indices: Vec<u16>,
}

impl CompactBatch {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    pub fn vertex_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.vertices.len() * 20);
        for v in &self.vertices {
            out.extend_from_slice(&v.pos[0].to_le_bytes());
            out.extend_from_slice(&v.pos[1].to_le_bytes());
            out.extend_from_slice(&v.pos[2].to_le_bytes());
            out.extend_from_slice(&v.tile_id.to_le_bytes());
            out.extend_from_slice(&[
                v.normal[0] as u8,
                v.normal[1] as u8,
                v.normal[2] as u8,
                v.normal[3] as u8,
            ]);
            out.extend_from_slice(&v.color);
            out.extend_from_slice(&v.uv[0].to_le_bytes());
            out.extend_from_slice(&v.uv[1].to_le_bytes());
        }
        out
    }

    pub fn index_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.indices.len() * 2);
        for &idx in &self.indices {
            out.extend_from_slice(&idx.to_le_bytes());
        }
        out
    }
}

/// Compact GPU-ready mesh for one 32³ macro-chunk (or `(32 * lod_step)³` in LOD mode).
#[derive(Clone, Debug)]
pub struct CompactChunkMesh {
    /// World-space origin subtracted before quantizing `CompactVertex::pos`.
    pub origin: [f32; 3],
    /// Scale multiplying `CompactVertex::pos` back into world-space offsets from `origin`.
    pub pos_scale: f32,
    /// Tight world-space AABB of geometry in this chunk (for frustum & Y-slice culling).
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub opaque: Vec<CompactBatch>,
    pub cutout: Vec<CompactBatch>,
    pub transparent: Vec<CompactBatch>,
}

impl CompactChunkMesh {
    pub fn is_empty(&self) -> bool {
        self.opaque.is_empty() && self.cutout.is_empty() && self.transparent.is_empty()
    }

    pub fn total_vertices(&self) -> usize {
        self.opaque.iter().map(|b| b.vertices.len()).sum::<usize>()
            + self.cutout.iter().map(|b| b.vertices.len()).sum::<usize>()
            + self
                .transparent
                .iter()
                .map(|b| b.vertices.len())
                .sum::<usize>()
    }

    pub fn total_triangles(&self) -> usize {
        (self.opaque.iter().map(|b| b.indices.len()).sum::<usize>()
            + self.cutout.iter().map(|b| b.indices.len()).sum::<usize>()
            + self
                .transparent
                .iter()
                .map(|b| b.indices.len())
                .sum::<usize>())
            / 3
    }
}

// ─── Palette Classification ─────────────────────────────────────────────────

const CULL_EMPTY: u8 = 0;
const CULL_OPAQUE: u8 = 1;
const CULL_WATER: u8 = 2;
const CULL_LAVA: u8 = 3;

const CELL_KEEP: u8 = 0;
const CELL_DROP: u8 = 1;
const CELL_APRON_AIR: u8 = 2;
// Values >= 2 encode transparent cull groups (glass, stained_glass, water, leaves, ...)

fn transparent_group_id(name: &str) -> u8 {
    let block_id = name.split(':').nth(1).unwrap_or(name);
    if block_id == "water" {
        return CULL_WATER;
    }
    if block_id == "lava" {
        return CULL_LAVA;
    }
    if block_id == "glass" || block_id.ends_with("_glass") {
        if block_id.contains("stained") {
            return 4;
        }
        if block_id == "tinted_glass" {
            return 5;
        }
        return 6;
    }
    if block_id == "glass_pane" || block_id.ends_with("_glass_pane") {
        if block_id.contains("stained") {
            return 7;
        }
        return 8;
    }
    match block_id {
        "ice" => 9,
        "packed_ice" => 10,
        "blue_ice" => 11,
        "frosted_ice" => 12,
        "slime_block" => 13,
        "honey_block" => 14,
        _ if block_id.ends_with("_leaves") => 15,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug)]
struct FastFace {
    /// 1-based tile_id in `tile_rects`.
    tile_id: u16,
    tint_rgb: [u8; 3],
}

#[derive(Clone, Copy, Debug)]
enum MeshKind {
    Air,
    /// Full opaque 1-element cube `[0..16]³` with all 6 faces & opaque textures.
    FastOpaqueCube([FastFace; 6]),
    /// Any other block (stairs, slabs, grass_block, glass, water, leaves, redstone, ...).
    Complex,
}

#[derive(Clone, Copy, Debug)]
struct PaletteEntry {
    cull: u8,
    kind: MeshKind,
    /// Representative face used when rendering at coarse LOD (`lod_step > 1`).
    lod_face: Option<FastFace>,
    /// True if the resolved block model may emit geometry outside `[0..16]³`
    /// (custom overhanging elements, rotated elements, or entity-rendered blocks
    /// like banners/signs/skulls whose JSON `elements` list is empty).
    has_overhang: bool,
}

const DIRS: [Direction; 6] = [
    Direction::Up,
    Direction::Down,
    Direction::North,
    Direction::South,
    Direction::West,
    Direction::East,
];

#[inline]
fn dir_index(d: Direction) -> usize {
    match d {
        Direction::Up => 0,
        Direction::Down => 1,
        Direction::North => 2,
        Direction::South => 3,
        Direction::West => 4,
        Direction::East => 5,
    }
}

#[inline]
fn dir_normal_snorm8(d: Direction) -> [i8; 4] {
    match d {
        Direction::Up => [0, 127, 0, 0],
        Direction::Down => [0, -127, 0, 0],
        Direction::North => [0, 0, -127, 0],
        Direction::South => [0, 0, 127, 0],
        Direction::West => [-127, 0, 0, 0],
        Direction::East => [127, 0, 0, 0],
    }
}

#[inline]
fn is_air_name(name: &str) -> bool {
    crate::universal_schematic::is_air(name)
        || crate::blockpedia::physics::lookup(name, |_| None).is_some_and(|p| p.is_air())
}

#[inline]
fn is_full_cube_model(model: &schematic_mesher::BlockModel) -> bool {
    if model.elements.len() != 1 {
        return false;
    }
    let e = &model.elements[0];
    if e.rotation.is_some() {
        return false;
    }
    const EPS: f32 = 0.001;
    if e.from[0].abs() > EPS
        || e.from[1].abs() > EPS
        || e.from[2].abs() > EPS
        || (e.to[0] - 16.0).abs() > EPS
        || (e.to[1] - 16.0).abs() > EPS
        || (e.to[2] - 16.0).abs() > EPS
    {
        return false;
    }
    e.faces.len() == 6 && DIRS.iter().all(|d| e.faces.contains_key(d))
}

#[inline]
fn model_has_overhang(model: &schematic_mesher::BlockModel) -> bool {
    if model.elements.is_empty() {
        return true;
    }
    const EPS: f32 = 0.01;
    model.elements.iter().any(|e| {
        e.from[0] < -EPS
            || e.from[1] < -EPS
            || e.from[2] < -EPS
            || e.to[0] > 16.0 + EPS
            || e.to[1] > 16.0 + EPS
            || e.to[2] > 16.0 + EPS
            || e.rotation.is_some()
    })
}

#[inline]
fn resolve_face_texture(reference: &str, resolved_textures: &HashMap<String, String>) -> Option<String> {
    if let Some(key) = reference.strip_prefix('#') {
        resolved_textures.get(key).cloned()
    } else {
        Some(reference.to_string())
    }
}

#[inline]
fn is_texture_fully_opaque(pack: &ResourcePack, path: &str) -> bool {
    let lookup = path.strip_prefix("minecraft:").unwrap_or(path);
    let Some(tex) = pack.get_texture(path).or_else(|| pack.get_texture(lookup)) else {
        return false;
    };
    let frame = tex.first_frame();
    frame
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|px| px[3] == 255)
}

#[inline]
fn is_default_full_uv(uv: Option<[f32; 4]>, rotation: i32) -> bool {
    if rotation != 0 {
        return false;
    }
    match uv {
        None => true,
        Some([u0, v0, u1, v1]) => {
            u0.abs() < 0.01
                && v0.abs() < 0.01
                && (u1 - 16.0).abs() < 0.01
                && (v1 - 16.0).abs() < 0.01
        }
    }
}

struct TileTable {
    map: HashMap<String, u16>,
    rects: Vec<[f32; 4]>,
}

impl TileTable {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            rects: Vec::new(),
        }
    }

    fn intern(&mut self, key: &str, region: &AtlasRegion) -> u16 {
        if let Some(&id) = self.map.get(key) {
            return id;
        }
        let id = (self.rects.len() + 1) as u16;
        self.rects.push([
            region.u_min,
            region.v_min,
            region.width(),
            region.height(),
        ]);
        self.map.insert(key.to_string(), id);
        id
    }
}

/// Matches `schematic_mesher::mesher::entity::particle::detect_particle_source`.
/// Any block that emits dynamic particle sprite sheets (`_particle/*`) must go
/// through `build_global_atlas` so those dynamic tiles are packed into the shared
/// atlas up front; otherwise `Mesher::build_atlas` silently rebuilds a mismatched
/// atlas on complex sub-chunks and shifts UVs relative to the uploaded atlas.
fn is_particle_source_block(input: &InputBlock) -> bool {
    let id = input.block_id();
    let is_lit = || input.properties.get("lit").is_some_and(|v| v == "true");
    match id {
        "torch" | "soul_torch" | "wall_torch" | "soul_wall_torch" | "lantern"
        | "soul_lantern" | "end_rod" => true,
        "campfire" | "soul_campfire" | "furnace" | "smoker" | "blast_furnace" => is_lit(),
        _ if id == "candle" || id.ends_with("_candle") => is_lit(),
        _ => false,
    }
}

/// Build the shared global atlas for a schematic without cloning `ResourcePack`
/// when only standard block models are present, falling back to `build_global_atlas`
/// whenever fluids, waterlogged blocks, block entities, dynamic particles,
/// inventory holograms, entities, or unresolved textures are present.
fn build_shared_atlas_fast(
    schematic: &UniversalSchematic,
    pack: &ResourcePackSource,
    config: &MeshConfig,
) -> Result<(TextureAtlas, bool)> {
    let mesher_config = config.to_mesher_config();
    let state_resolver = StateResolver::new(&pack.pack);
    let model_resolver = ModelResolver::new(&pack.pack);

    let mut needs_mesher_discovery = false;
    let mut texture_refs: HashSet<String> = HashSet::new();
    let mut seen_states: HashSet<&BlockState> = HashSet::new();

    for region in schematic.regions_by_name() {
        if !region.entities.is_empty() || !region.block_entities.is_empty() {
            needs_mesher_discovery = true;
        }
        for state in region.palette_slice() {
            if is_air_name(&state.name) || !seen_states.insert(state) {
                continue;
            }
            let input = block_state_to_input_block(state);
            if FluidState::from_block(&input).is_some()
                || is_waterlogged(&input)
                || detect_block_entity(&input).is_some()
                || input.properties.contains_key("inventory")
                || (mesher_config.enable_particles && is_particle_source_block(&input))
            {
                needs_mesher_discovery = true;
                continue;
            }
            let Ok(variants) = state_resolver.resolve(&input) else {
                needs_mesher_discovery = true;
                continue;
            };
            if variants.is_empty() {
                needs_mesher_discovery = true;
                continue;
            }
            for v in &variants {
                let Ok(model) = model_resolver.resolve(&v.model_location()) else {
                    needs_mesher_discovery = true;
                    continue;
                };
                let resolved_textures = model_resolver.resolve_textures(&model);
                for elem in &model.elements {
                    for face in elem.faces.values() {
                        if let Some(resolved) = resolve_face_texture(&face.texture, &resolved_textures) {
                            let lookup = resolved.strip_prefix("minecraft:").unwrap_or(&resolved);
                            if pack.pack.get_texture(&resolved).is_none()
                                && pack.pack.get_texture(lookup).is_none()
                            {
                                needs_mesher_discovery = true;
                            }
                            texture_refs.insert(resolved);
                        } else {
                            needs_mesher_discovery = true;
                        }
                    }
                }
            }
        }
    }

    if needs_mesher_discovery {
        // Fall back to full mesher discovery so liquids, dynamic particles,
        // block entities, mobs, banners, and player heads get all their textures
        // into the single global atlas.
        let atlas = super::build_global_atlas(schematic, pack, config)?;
        return Ok((atlas, true));
    }

    if texture_refs.is_empty() {
        return Ok((TextureAtlas::empty(), false));
    }

    let mut atlas_builder =
        AtlasBuilder::new(mesher_config.atlas_max_size, mesher_config.atlas_padding);
    for texture_ref in &texture_refs {
        let lookup = texture_ref.strip_prefix("minecraft:").unwrap_or(texture_ref);
        if let Some(texture) = pack.pack.get_texture(texture_ref).or_else(|| pack.pack.get_texture(lookup)) {
            atlas_builder.add_texture(texture_ref.clone(), texture.first_frame());
        }
    }
    let atlas = atlas_builder
        .build()
        .map_err(|e| MeshError::Meshing(e.to_string()))?;
    Ok((atlas, false))
}

fn classify_region_palette(
    region: &Region,
    pack: &ResourcePack,
    mesher_config: &MesherConfig,
    atlas: &TextureAtlas,
    tiles: &mut TileTable,
) -> (Vec<PaletteEntry>, Vec<InputBlock>) {
    let state_resolver = StateResolver::new(pack);
    let model_resolver = ModelResolver::new(pack);
    let mut entries = Vec::with_capacity(region.palette.len());
    let mut inputs = Vec::with_capacity(region.palette.len());

    for state in &region.palette {
        let input = block_state_to_input_block(state);
        if is_air_name(&state.name) {
            entries.push(PaletteEntry {
                cull: CULL_EMPTY,
                kind: MeshKind::Air,
                lod_face: None,
                has_overhang: false,
            });
            inputs.push(input);
            continue;
        }

        let tgroup = transparent_group_id(&state.name);
        if tgroup != 0 || FluidState::from_block(&input).is_some() {
            // Find any representative texture for coarse LOD mode.
            let lod_face = resolve_lod_face(&input, pack, &state_resolver, &model_resolver, mesher_config, atlas, tiles);
            entries.push(PaletteEntry {
                cull: if tgroup != 0 { tgroup } else { CULL_EMPTY },
                kind: MeshKind::Complex,
                lod_face,
                has_overhang: false,
            });
            inputs.push(input);
            continue;
        }

        let Ok(variants) = state_resolver.resolve(&input) else {
            entries.push(PaletteEntry {
                cull: CULL_EMPTY,
                kind: MeshKind::Complex,
                lod_face: None,
                has_overhang: true,
            });
            inputs.push(input);
            continue;
        };
        if variants.is_empty() {
            entries.push(PaletteEntry {
                cull: CULL_EMPTY,
                kind: MeshKind::Complex,
                lod_face: None,
                has_overhang: true,
            });
            inputs.push(input);
            continue;
        }

        // Check if every variant is a full opaque cube (matches FaceCuller) and
        // whether any variant can overhang outside [0..16]³.
        let mut all_opaque_cube = true;
        let mut has_overhang = false;
        let mut fast_faces: Option<[FastFace; 6]> = None;
        let mut lod_face: Option<FastFace> = None;

        for (vi, variant) in variants.iter().enumerate() {
            let Ok(model) = model_resolver.resolve(&variant.model_location()) else {
                all_opaque_cube = false;
                has_overhang = true;
                continue;
            };
            if model_has_overhang(&model) {
                has_overhang = true;
            }
            let resolved_textures = model_resolver.resolve_textures(&model);
            if lod_face.is_none() {
                lod_face = extract_first_face(
                    &input,
                    &model,
                    &resolved_textures,
                    mesher_config,
                    atlas,
                    tiles,
                );
            }
            if !is_full_cube_model(&model) {
                all_opaque_cube = false;
                continue;
            }
            // Fast greedy path requires 1 unrotated variant, 1 unrotated element,
            // default UVs, and fully opaque textures on all 6 faces.
            if vi == 0
                && variants.len() == 1
                && variant.x == 0
                && variant.y == 0
                && model.elements[0].rotation.is_none()
            {
                let elem = &model.elements[0];
                let mut faces = [FastFace {
                    tile_id: 0,
                    tint_rgb: [255, 255, 255],
                }; 6];
                let mut ok = true;
                for dir in DIRS {
                    let Some(face) = elem.faces.get(&dir) else {
                        ok = false;
                        break;
                    };
                    if !is_default_full_uv(face.uv, face.rotation) {
                        ok = false;
                        break;
                    }
                    let Some(resolved) = resolve_face_texture(&face.texture, &resolved_textures) else {
                        ok = false;
                        break;
                    };
                    let clean = resolved.strip_prefix("minecraft:").unwrap_or(&resolved);
                    if !is_texture_fully_opaque(pack, &resolved) {
                        ok = false;
                        break;
                    }
                    let Some(region_uv) = atlas
                        .get_region(&resolved)
                        .or_else(|| atlas.get_region(clean))
                    else {
                        ok = false;
                        break;
                    };
                    let tile_id = tiles.intern(clean, region_uv);
                    let tint = mesher_config.tint_provider.get_tint(&input, face.tintindex);
                    faces[dir_index(dir)] = FastFace {
                        tile_id,
                        tint_rgb: [
                            (tint[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (tint[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                            (tint[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                        ],
                    };
                }
                if ok {
                    fast_faces = Some(faces);
                    lod_face = Some(faces[0]);
                }
            }
        }

        let cull = if all_opaque_cube { CULL_OPAQUE } else { CULL_EMPTY };
        let kind = match fast_faces {
            Some(f) if all_opaque_cube => MeshKind::FastOpaqueCube(f),
            _ => MeshKind::Complex,
        };
        entries.push(PaletteEntry {
            cull,
            kind,
            lod_face,
            has_overhang,
        });
        inputs.push(input);
    }

    (entries, inputs)
}

fn extract_first_face(
    input: &InputBlock,
    model: &schematic_mesher::BlockModel,
    resolved_textures: &HashMap<String, String>,
    mesher_config: &MesherConfig,
    atlas: &TextureAtlas,
    tiles: &mut TileTable,
) -> Option<FastFace> {
    let elem = model.elements.first()?;
    let face = elem
        .faces
        .get(&Direction::Up)
        .or_else(|| elem.faces.values().next())?;
    let resolved = resolve_face_texture(&face.texture, resolved_textures)?;
    let clean = resolved.strip_prefix("minecraft:").unwrap_or(&resolved);
    let region_uv = atlas
        .get_region(&resolved)
        .or_else(|| atlas.get_region(clean))?;
    let tile_id = tiles.intern(clean, region_uv);
    let tint = mesher_config.tint_provider.get_tint(input, face.tintindex);
    Some(FastFace {
        tile_id,
        tint_rgb: [
            (tint[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (tint[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (tint[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        ],
    })
}

fn resolve_lod_face(
    input: &InputBlock,
    _pack: &ResourcePack,
    state_resolver: &StateResolver<'_>,
    model_resolver: &ModelResolver<'_>,
    mesher_config: &MesherConfig,
    atlas: &TextureAtlas,
    tiles: &mut TileTable,
) -> Option<FastFace> {
    if FluidState::from_block(input).is_some() {
        let is_water = input.block_id() == "water";
        let tex = if is_water {
            "block/water_still"
        } else {
            "block/lava_still"
        };
        let pref = format!("minecraft:{tex}");
        let region_uv = atlas.get_region(&pref).or_else(|| atlas.get_region(tex))?;
        let tile_id = tiles.intern(tex, region_uv);
        let tint = if is_water {
            mesher_config.tint_provider.colors().water
        } else {
            [1.0, 1.0, 1.0, 1.0]
        };
        return Some(FastFace {
            tile_id,
            tint_rgb: [
                (tint[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                (tint[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                (tint[2].clamp(0.0, 1.0) * 255.0).round() as u8,
            ],
        });
    }
    let variants = state_resolver.resolve(input).ok()?;
    let v = variants.first()?;
    let model = model_resolver.resolve(&v.model_location()).ok()?;
    let resolved_textures = model_resolver.resolve_textures(&model);
    extract_first_face(input, &model, &resolved_textures, mesher_config, atlas, tiles)
}

// ─── Batch Builder ──────────────────────────────────────────────────────────

struct LayerBuilder {
    batches: Vec<CompactBatch>,
    cur_verts: Vec<CompactVertex>,
    cur_indices: Vec<u16>,
    bounds_min: [f32; 3],
    bounds_max: [f32; 3],
}

impl LayerBuilder {
    fn new() -> Self {
        Self {
            batches: Vec::new(),
            cur_verts: Vec::new(),
            cur_indices: Vec::new(),
            bounds_min: [f32::MAX; 3],
            bounds_max: [f32::MIN; 3],
        }
    }

    fn flush(&mut self) -> Result<()> {
        if !self.cur_indices.is_empty() {
            self.batches.push(CompactBatch {
                vertices: std::mem::take(&mut self.cur_verts),
                indices: std::mem::take(&mut self.cur_indices),
            });
        }
        Ok(())
    }

    fn ensure_space(&mut self, add_verts: usize, add_indices: usize) -> Result<()> {
        if self.cur_verts.len() + add_verts > u16::MAX as usize {
            self.flush()?;
        }
        self.cur_verts
            .try_reserve(add_verts)
            .map_err(|e| MeshError::Meshing(format!("out of memory reserving vertices: {e}")))?;
        self.cur_indices
            .try_reserve(add_indices)
            .map_err(|e| MeshError::Meshing(format!("out of memory reserving indices: {e}")))?;
        Ok(())
    }

    fn extend_bounds(&mut self, world_pos: [f32; 3]) {
        for i in 0..3 {
            self.bounds_min[i] = self.bounds_min[i].min(world_pos[i]);
            self.bounds_max[i] = self.bounds_max[i].max(world_pos[i]);
        }
    }

    fn push_quad(
        &mut self,
        verts: [CompactVertex; 4],
        world_corners: [[f32; 3]; 4],
        ao: [u8; 4],
    ) -> Result<()> {
        self.ensure_space(4, 6)?;
        let base = self.cur_verts.len() as u16;
        self.cur_verts.extend_from_slice(&verts);
        for c in world_corners {
            self.extend_bounds(c);
        }
        if ao[0] as u16 + ao[2] as u16 > ao[1] as u16 + ao[3] as u16 {
            self.cur_indices
                .extend_from_slice(&[base + 1, base, base + 3, base + 1, base + 3, base + 2]);
        } else {
            self.cur_indices
                .extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
        }
        Ok(())
    }

    /// Pack triangles from a `schematic_mesher::MeshLayer` using the 18³
    /// `cell_state` classification (`CELL_KEEP` = exposed interior block or
    /// interior air cell; `CELL_DROP` = buried helper or non-air apron block;
    /// `CELL_APRON_AIR` = air cell in the 1-block apron). When
    /// `allow_outside_air` is true (sub-chunk contains an overhanging block or
    /// entity), triangles whose centroid lands in apron air or beyond the apron
    /// are kept as well.
    fn push_mesher_layer(
        &mut self,
        layer: &MeshLayer,
        origin: [f32; 3],
        inv_scale: f32,
        sub_origin: [i32; 3],
        cell_state: &[u8; 18 * 18 * 18],
        allow_outside_air: bool,
    ) -> Result<()> {
        if layer.indices.is_empty() {
            return Ok(());
        }
        let [bx, by, bz] = sub_origin;
        // `(layer index, batch index)` of the last triangle kept, so the two
        // triangles of a quad share its four vertices.
        let mut previous: [Option<(u32, u16)>; 3] = [None; 3];
        for tri in layer.indices.as_chunks::<3>().0 {
            let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            let p0 = layer.positions[i0];
            let p1 = layer.positions[i1];
            let p2 = layer.positions[i2];
            let n0 = layer.normals[i0];
            let n1 = layer.normals[i1];
            let n2 = layer.normals[i2];
            // Only nudge a centroid axis inward along -normal when that axis
            // sits right on a block boundary plane (`k + 0.5`). Triangles already
            // inset inside a block (such as double-sided fluid faces at `eps=0.001`
            // whose back face carries an inward normal) stay in their owning cell.
            let snap_inward = |raw: f32, avg_n: f32| -> f32 {
                let shifted = raw + 0.5;
                if (shifted - shifted.round()).abs() < 5e-4 {
                    raw - avg_n * 0.002
                } else {
                    raw
                }
            };
            let cx = snap_inward(
                (p0[0] + p1[0] + p2[0]) * (1.0 / 3.0),
                (n0[0] + n1[0] + n2[0]) * (1.0 / 3.0),
            );
            let cy = snap_inward(
                (p0[1] + p1[1] + p2[1]) * (1.0 / 3.0),
                (n0[1] + n1[1] + n2[1]) * (1.0 / 3.0),
            );
            let cz = snap_inward(
                (p0[2] + p1[2] + p2[2]) * (1.0 / 3.0),
                (n0[2] + n1[2] + n2[2]) * (1.0 / 3.0),
            );
            let olx = (cx - (bx as f32 - 0.5)).floor() as i32 + 1;
            let oly = (cy - (by as f32 - 0.5)).floor() as i32 + 1;
            let olz = (cz - (bz as f32 - 0.5)).floor() as i32 + 1;
            let keep = if (0..18).contains(&olx)
                && (0..18).contains(&oly)
                && (0..18).contains(&olz)
            {
                match cell_state[(oly as usize * 18 + olz as usize) * 18 + olx as usize] {
                    CELL_KEEP => true,
                    CELL_APRON_AIR => allow_outside_air,
                    _ => false,
                }
            } else {
                allow_outside_air
            };
            if !keep {
                continue;
            }
            self.ensure_space(3, 3)?;
            if self.cur_verts.is_empty() {
                // A new batch: earlier vertices are out of reach.
                previous = [None; 3];
            }
            let mut current = [None; 3];
            for (slot, &source) in current.iter_mut().zip(tri) {
                if let Some(shared) = previous.iter().flatten().find(|(i, _)| *i == source) {
                    *slot = Some(*shared);
                    self.cur_indices.push(shared.1);
                    continue;
                }
                let index = self.cur_verts.len() as u16;
                *slot = Some((source, index));
                self.cur_indices.push(index);
                let vi = source as usize;
                let p = layer.positions[vi];
                let n = layer.normals[vi];
                let uv = layer.uvs[vi];
                let c = layer.colors[vi];
                self.extend_bounds(p);
                self.cur_verts.push(CompactVertex {
                    pos: [
                        ((p[0] - origin[0]) * inv_scale)
                            .round()
                            .clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                        ((p[1] - origin[1]) * inv_scale)
                            .round()
                            .clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                        ((p[2] - origin[2]) * inv_scale)
                            .round()
                            .clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                    ],
                    tile_id: 0,
                    normal: [
                        (n[0].clamp(-1.0, 1.0) * 127.0).round() as i8,
                        (n[1].clamp(-1.0, 1.0) * 127.0).round() as i8,
                        (n[2].clamp(-1.0, 1.0) * 127.0).round() as i8,
                        0,
                    ],
                    color: [
                        (c[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (c[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (c[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (c[3].clamp(0.0, 1.0) * 255.0).round() as u8,
                    ],
                    uv: [
                        (uv[0].clamp(0.0, 1.0) * 65535.0).round() as u16,
                        (uv[1].clamp(0.0, 1.0) * 65535.0).round() as u16,
                    ],
                });
            }
            previous = current;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(Vec<CompactBatch>, [f32; 3], [f32; 3])> {
        self.flush()?;
        Ok((self.batches, self.bounds_min, self.bounds_max))
    }
}

// ─── Greedy 2D Slice Mesher (AO-exact) ──────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
struct FaceKey {
    tile_id: u16,
    tint: [u8; 3],
    ao: [u8; 4],
}

#[inline]
fn apply_ao_rgb(tint: [u8; 3], ao: u8, intensity: f32) -> [u8; 4] {
    let f = 1.0 - intensity * (1.0 - ao as f32 / 3.0);
    [
        (tint[0] as f32 * f).round().clamp(0.0, 255.0) as u8,
        (tint[1] as f32 * f).round().clamp(0.0, 255.0) as u8,
        (tint[2] as f32 * f).round().clamp(0.0, 255.0) as u8,
        255,
    ]
}

/// Run AO-exact 2D greedy rectangle merging on a `size × size` mask (`size <= 32`)
/// and emit `CompactVertex` quads into `builder`.
#[allow(clippy::too_many_arguments)]
fn greedy_emit_slice(
    dir: Direction,
    layer: i32,
    size: usize,
    mask: &mut [Option<FaceKey>],
    sub_offset: [i32; 3],
    cell_step: i32,
    chunk_origin: [f32; 3],
    inv_scale: f32,
    ao_intensity: f32,
    builder: &mut LayerBuilder,
) -> Result<()> {
    let normal = dir_normal_snorm8(dir);
    for v in 0..size {
        let mut u = 0;
        while u < size {
            let Some(key) = mask[v * size + u] else {
                u += 1;
                continue;
            };
            // Extend along U only when AO is constant along U (ao[0]==ao[1] && ao[3]==ao[2]).
            let can_merge_u = key.ao[0] == key.ao[1] && key.ao[3] == key.ao[2];
            let mut w = 1usize;
            if can_merge_u {
                while u + w < size && mask[v * size + u + w] == Some(key) {
                    w += 1;
                }
            }
            // Extend along V only when AO is constant along V (ao[0]==ao[3] && ao[1]==ao[2]).
            let can_merge_v = key.ao[0] == key.ao[3] && key.ao[1] == key.ao[2];
            let mut h = 1usize;
            if can_merge_v {
                'v_loop: while v + h < size {
                    for du in 0..w {
                        if mask[(v + h) * size + u + du] != Some(key) {
                            break 'v_loop;
                        }
                    }
                    h += 1;
                }
            }
            // Clear merged cells
            for dv in 0..h {
                for du in 0..w {
                    mask[(v + dv) * size + u + du] = None;
                }
            }

            // Compute local coordinates relative to chunk_origin (in block units).
            // `sub_offset` is the sub-chunk offset relative to the macro-chunk origin (in blocks).
            let u0 = (u as i32 * cell_step) as f32;
            let u1 = ((u + w) as i32 * cell_step) as f32;
            let v0 = (v as i32 * cell_step) as f32;
            let v1 = ((v + h) as i32 * cell_step) as f32;
            let l0 = (layer * cell_step) as f32;
            let l1 = ((layer + 1) * cell_step) as f32;
            let (ox, oy, oz) = (sub_offset[0] as f32, sub_offset[1] as f32, sub_offset[2] as f32);

            let local_corners: [[f32; 3]; 4] = match dir {
                Direction::Up => [
                    [ox + u0, oy + l1, oz + v0],
                    [ox + u1, oy + l1, oz + v0],
                    [ox + u1, oy + l1, oz + v1],
                    [ox + u0, oy + l1, oz + v1],
                ],
                Direction::Down => [
                    [ox + u0, oy + l0, oz + v1],
                    [ox + u1, oy + l0, oz + v1],
                    [ox + u1, oy + l0, oz + v0],
                    [ox + u0, oy + l0, oz + v0],
                ],
                Direction::North => [
                    [ox + u1, oy + v1, oz + l0],
                    [ox + u0, oy + v1, oz + l0],
                    [ox + u0, oy + v0, oz + l0],
                    [ox + u1, oy + v0, oz + l0],
                ],
                Direction::South => [
                    [ox + u0, oy + v1, oz + l1],
                    [ox + u1, oy + v1, oz + l1],
                    [ox + u1, oy + v0, oz + l1],
                    [ox + u0, oy + v0, oz + l1],
                ],
                Direction::West => [
                    [ox + l0, oy + v1, oz + u0],
                    [ox + l0, oy + v1, oz + u1],
                    [ox + l0, oy + v0, oz + u1],
                    [ox + l0, oy + v0, oz + u0],
                ],
                Direction::East => [
                    [ox + l1, oy + v1, oz + u1],
                    [ox + l1, oy + v1, oz + u0],
                    [ox + l1, oy + v0, oz + u0],
                    [ox + l1, oy + v0, oz + u1],
                ],
            };

            let world_corners = [
                [
                    chunk_origin[0] + local_corners[0][0],
                    chunk_origin[1] + local_corners[0][1],
                    chunk_origin[2] + local_corners[0][2],
                ],
                [
                    chunk_origin[0] + local_corners[1][0],
                    chunk_origin[1] + local_corners[1][1],
                    chunk_origin[2] + local_corners[1][2],
                ],
                [
                    chunk_origin[0] + local_corners[2][0],
                    chunk_origin[1] + local_corners[2][1],
                    chunk_origin[2] + local_corners[2][2],
                ],
                [
                    chunk_origin[0] + local_corners[3][0],
                    chunk_origin[1] + local_corners[3][1],
                    chunk_origin[2] + local_corners[3][2],
                ],
            ];

            let uv_w = (w as u16).saturating_mul(1024);
            let uv_h = (h as u16).saturating_mul(1024);
            let uvs = [[0, 0], [uv_w, 0], [uv_w, uv_h], [0, uv_h]];

            let verts = [0, 1, 2, 3].map(|i| CompactVertex {
                pos: [
                    (local_corners[i][0] * inv_scale)
                        .round()
                        .clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                    (local_corners[i][1] * inv_scale)
                        .round()
                        .clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                    (local_corners[i][2] * inv_scale)
                        .round()
                        .clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                ],
                tile_id: key.tile_id,
                normal,
                color: apply_ao_rgb(key.tint, key.ao[i], ao_intensity),
                uv: uvs[i],
            });

            builder.push_quad(verts, world_corners, key.ao)?;
            u += w;
        }
    }
    Ok(())
}

// ─── Small Palette-Indexed BlockSource for Complex 16³ Sub-Chunks ───────────

struct SubChunkBlockSource<'a> {
    blocks: Vec<(MesherBlockPosition, u32)>,
    palette: &'a [InputBlock],
    extra_palette: Vec<InputBlock>,
    bounds: MesherBoundingBox,
}

impl<'a> BlockSource for SubChunkBlockSource<'a> {
    fn get_block(&self, pos: MesherBlockPosition) -> Option<&InputBlock> {
        // Only used infrequently; linear scan is never called by Mesher::mesh.
        self.blocks.iter().find(|(p, _)| *p == pos).map(|(_, idx)| {
            let i = *idx as usize;
            if i < self.palette.len() {
                &self.palette[i]
            } else {
                &self.extra_palette[i - self.palette.len()]
            }
        })
    }

    fn iter_blocks(&self) -> Box<dyn Iterator<Item = (MesherBlockPosition, &InputBlock)> + '_> {
        let base_len = self.palette.len();
        Box::new(self.blocks.iter().map(move |(pos, idx)| {
            let i = *idx as usize;
            let block = if i < base_len {
                &self.palette[i]
            } else {
                &self.extra_palette[i - base_len]
            };
            (*pos, block)
        }))
    }

    fn bounds(&self) -> MesherBoundingBox {
        self.bounds
    }
}

// ─── Streaming Chunk Iterator ───────────────────────────────────────────────

struct RegionJob<'a> {
    region: &'a Region,
    palette: Vec<PaletteEntry>,
    inputs: Vec<InputBlock>,
    head_overrides: HashMap<(i32, i32, i32), InputBlock>,
    /// Sub-chunk coordinates `(sx, sy, sz)` (16-block grid) that contain a
    /// block entity or entity (forcing that 16³ sub-chunk through schematic-mesher).
    special_subchunks: HashSet<(i32, i32, i32)>,
    /// Macro-chunk grid bounds in 32*lod_step units relative to `region_min`.
    region_min: (i32, i32, i32),
    region_max: (i32, i32, i32),
    macro_dims: (usize, usize, usize),
}

/// Streaming iterator yielding one [`CompactChunkMesh`] per non-empty 32³
/// macro-chunk (or `(32 * lod_step)³` in coarse LOD mode).
///
/// Holds one scratch apron (~157 KiB) per worker in RAM while streaming. On
/// native, chunks are meshed a small window ahead on the rayon pool and yielded
/// in the same order a sequential walk would; wasm32 meshes one at a time.
pub struct CompactChunkStream<'a> {
    pack: &'a ResourcePackSource,
    mesher_config: MesherConfig,
    /// Shared atlas taken once by the caller for GPU upload.
    atlas: Option<TextureAtlas>,
    /// Atlas metadata stub (zero pixels) passed to `schematic-mesher` on complex chunks.
    atlas_stub: TextureAtlas,
    /// Shared greedy tile rects `[u_min, v_min, u_size, v_size]` indexed by `tile_id - 1`.
    tile_rects: Vec<[f32; 4]>,
    /// Lazily instantiated `Mesher` — NEVER created for pure full-cube builds!
    complex_mesher: OnceLock<Mesher>,
    lod_step: u32,
    regions: Vec<RegionJob<'a>>,
    region_idx: usize,
    macro_cursor: usize,
    /// Meshed chunks not yet yielded, in order.
    ready: VecDeque<Result<CompactChunkMesh>>,
    /// One reused scratch per concurrently meshed chunk.
    scratch: Vec<Scratch>,
}

/// Buffers reused from one macro-chunk to the next.
struct Scratch {
    /// 18³ local palette-index apron for 16³ sub-chunk fast meshing.
    apron18: Vec<u32>,
    /// 34³ local palette-index apron for coarse LOD macro-chunk meshing.
    apron34: Vec<u32>,
    /// 32×32 greedy slice mask.
    mask: Vec<Option<FaceKey>>,
}

impl Scratch {
    fn new() -> Self {
        Self {
            apron18: vec![u32::MAX; 18 * 18 * 18],
            apron34: vec![u32::MAX; 34 * 34 * 34],
            mask: vec![None; 32 * 32],
        }
    }
}

impl<'a> CompactChunkStream<'a> {
    /// Take the single shared [`TextureAtlas`] to upload once to the GPU.
    pub fn take_atlas(&mut self) -> Option<TextureAtlas> {
        self.atlas.take()
    }

    /// Borrow the tile UV rectangles (`[u_min, v_min, u_size, v_size]`) indexed
    /// by `CompactVertex::tile_id - 1`.
    pub fn tile_rects(&self) -> &[[f32; 4]] {
        &self.tile_rects
    }

    pub fn lod_step(&self) -> u32 {
        self.lod_step
    }

    fn complex_mesher(&self) -> &Mesher {
        self.complex_mesher.get_or_init(|| {
            let mut cfg = self.mesher_config.clone();
            cfg.pre_built_atlas = Some(self.atlas_stub.clone());
            Mesher::with_config(self.pack.pack.clone(), cfg)
        })
    }

    /// The next macro-chunk to mesh: `(region index, chunk index)`.
    fn next_job(&mut self) -> Option<(usize, usize)> {
        while let Some(region) = self.regions.get(self.region_idx) {
            let (nx, ny, nz) = region.macro_dims;
            if self.macro_cursor < nx * ny * nz {
                self.macro_cursor += 1;
                return Some((self.region_idx, self.macro_cursor - 1));
            }
            self.region_idx += 1;
            self.macro_cursor = 0;
        }
        None
    }

    /// Mesh the next window of macro-chunks into `ready`. False once there are
    /// none left.
    fn refill(&mut self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        let window = rayon::current_num_threads().max(1);
        #[cfg(target_arch = "wasm32")]
        let window = 1;
        let jobs: Vec<(usize, usize)> = std::iter::from_fn(|| self.next_job()).take(window).collect();
        if jobs.is_empty() {
            return false;
        }
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.resize_with(jobs.len().max(scratch.len()), Scratch::new);
        let this = &*self;
        #[cfg(not(target_arch = "wasm32"))]
        let meshed: Vec<Result<Option<CompactChunkMesh>>> = {
            use rayon::prelude::*;
            jobs.par_iter()
                .zip(&mut scratch)
                .with_max_len(1)
                .map(|(&(region, chunk), scratch)| this.mesh_macro_chunk(region, chunk, scratch))
                .collect()
        };
        #[cfg(target_arch = "wasm32")]
        let meshed: Vec<Result<Option<CompactChunkMesh>>> = jobs
            .iter()
            .zip(&mut scratch)
            .map(|(&(region, chunk), scratch)| this.mesh_macro_chunk(region, chunk, scratch))
            .collect();
        self.scratch = scratch;
        self.ready.extend(meshed.into_iter().filter_map(Result::transpose));
        true
    }
}

/// Fast uniform-chunk check on a `Region`'s storage for 16³ storage chunks.
/// Returns `Some(cull_kind)` if the 16³ box `[bx..bx+16, by..by+16, bz..bz+16]`
/// is completely outside the region (returns `Some(CULL_EMPTY)`) or lies on an
/// aligned uniform chunk (returns `Some(palette[u].cull)`). Returns `None` if
/// the 16³ box has mixed cells or is unaligned.
#[inline]
fn uniform_16_cull(
    region: &Region,
    palette: &[PaletteEntry],
    bx: i32,
    by: i32,
    bz: i32,
) -> Option<u8> {
    let bbox = region.get_bounding_box();
    if bx + 15 < bbox.min.0
        || bx > bbox.max.0
        || by + 15 < bbox.min.1
        || by > bbox.max.1
        || bz + 15 < bbox.min.2
        || bz > bbox.max.2
    {
        return Some(CULL_EMPTY);
    }
    let storage = region.storage();
    let (origin, dims) = storage.chunked_grid_info()?;
    let dx = bx - origin.0;
    let dy = by - origin.1;
    let dz = bz - origin.2;
    if dx < 0 || dy < 0 || dz < 0 || (dx & 15) != 0 || (dy & 15) != 0 || (dz & 15) != 0 {
        return None;
    }
    let (cx, cy, cz) = ((dx >> 4) as usize, (dy >> 4) as usize, (dz >> 4) as usize);
    if cx >= dims.0 || cy >= dims.1 || cz >= dims.2 {
        return Some(CULL_EMPTY);
    }
    // Check that the chunk does not cross the outer bbox boundary when non-air.
    match storage.chunk_ref(cx, cy, cz)? {
        ChunkRef::Uniform(u) => {
            let cull = palette.get(u as usize).map_or(CULL_EMPTY, |e| e.cull);
            if cull == CULL_EMPTY {
                return Some(CULL_EMPTY);
            }
            // Non-empty uniform chunk: only truly uniform across all 16³ if fully inside bbox.
            if bx >= bbox.min.0
                && bx + 15 <= bbox.max.0
                && by >= bbox.min.1
                && by + 15 <= bbox.max.1
                && bz >= bbox.min.2
                && bz + 15 <= bbox.max.2
            {
                Some(cull)
            } else {
                None
            }
        }
        ChunkRef::NonUniform => None,
    }
}

/// Check if a 16³ sub-chunk at `(bx, by, bz)` can be skipped completely in O(1):
/// either it is uniform air, OR it is uniform opaque/transparent and all 6
/// neighboring 16³ chunks occlude it completely.
#[inline]
fn can_skip_subchunk_16(
    job: &RegionJob<'_>,
    bx: i32,
    by: i32,
    bz: i32,
) -> bool {
    if !job.special_subchunks.is_empty()
        && job
            .special_subchunks
            .contains(&(bx.div_euclid(16), by.div_euclid(16), bz.div_euclid(16)))
    {
        return false;
    }
    let Some(my_cull) = uniform_16_cull(job.region, &job.palette, bx, by, bz) else {
        return false;
    };
    if my_cull == CULL_EMPTY {
        return true;
    }
    // Uniform opaque or transparent chunk: skip iff all 6 face neighbors are
    // uniform opaque (or same transparent group). For fluids (water/lava), the
    // top face (+Y) is only occluded by the same fluid above, not by an opaque
    // block, because fluid surfaces sit below full block height.
    let occludes = |nc: Option<u8>| match nc {
        Some(CULL_OPAQUE) => true,
        Some(g) if g >= 2 && my_cull == g => true,
        _ => false,
    };
    let up_occluded = if my_cull == CULL_WATER || my_cull == CULL_LAVA {
        uniform_16_cull(job.region, &job.palette, bx, by + 16, bz) == Some(my_cull)
    } else {
        occludes(uniform_16_cull(job.region, &job.palette, bx, by + 16, bz))
    };
    occludes(uniform_16_cull(job.region, &job.palette, bx + 16, by, bz))
        && occludes(uniform_16_cull(job.region, &job.palette, bx - 16, by, bz))
        && up_occluded
        && occludes(uniform_16_cull(job.region, &job.palette, bx, by - 16, bz))
        && occludes(uniform_16_cull(job.region, &job.palette, bx, by, bz + 16))
        && occludes(uniform_16_cull(job.region, &job.palette, bx, by, bz - 16))
}

/// Fill an `18×18×18` apron (`[ly][lz][lx]`, X fastest) around `[bx..bx+16, by..by+16, bz..bz+16]`.
/// Cells outside `region`'s bounds get `air_sentinel` (`u32::MAX`).
fn fill_apron_18(region: &Region, bx: i32, by: i32, bz: i32, apron: &mut [u32]) {
    apron.fill(u32::MAX);
    let bbox = region.get_bounding_box();
    let x0 = (bx - 1).max(bbox.min.0);
    let x1 = (bx + 16).min(bbox.max.0);
    let y0 = (by - 1).max(bbox.min.1);
    let y1 = (by + 16).min(bbox.max.1);
    let z0 = (bz - 1).max(bbox.min.2);
    let z1 = (bz + 16).min(bbox.max.2);
    if x0 > x1 || y0 > y1 || z0 > z1 {
        return;
    }
    let storage = region.storage();
    for y in y0..=y1 {
        let ly = (y - (by - 1)) as usize;
        for z in z0..=z1 {
            let lz = (z - (bz - 1)) as usize;
            let row_base = (ly * 18 + lz) * 18;
            for (seg_x, seg) in storage.row(y, z, x0, x1) {
                let lx = (seg_x - (bx - 1)) as usize;
                apron[row_base + lx..row_base + lx + seg.len()].copy_from_slice(&seg);
            }
        }
    }
}

#[inline]
fn apron_cull(palette: &[PaletteEntry], idx: u32) -> u8 {
    if idx == u32::MAX {
        CULL_EMPTY
    } else {
        palette.get(idx as usize).map_or(CULL_EMPTY, |e| e.cull)
    }
}

#[inline]
fn face_occluded(my_cull: u8, neighbor_cull: u8) -> bool {
    neighbor_cull == CULL_OPAQUE || (my_cull >= 2 && neighbor_cull == my_cull)
}

#[inline]
fn up_face_occluded(my_cull: u8, up_cull: u8) -> bool {
    if my_cull == CULL_WATER || my_cull == CULL_LAVA {
        up_cull == my_cull
    } else {
        face_occluded(my_cull, up_cull)
    }
}

#[inline]
fn is_buried_in_apron(palette: &[PaletteEntry], apron: &[u32], lx: usize, ly: usize, lz: usize) -> bool {
    let idx = apron[(ly * 18 + lz) * 18 + lx];
    if idx == u32::MAX {
        return true;
    }
    let c = palette[idx as usize].cull;
    if c == CULL_EMPTY {
        return false;
    }
    let base = (ly * 18 + lz) * 18 + lx;
    face_occluded(c, apron_cull(palette, apron[base + 1]))
        && face_occluded(c, apron_cull(palette, apron[base - 1]))
        && up_face_occluded(c, apron_cull(palette, apron[base + 18 * 18]))
        && face_occluded(c, apron_cull(palette, apron[base - 18 * 18]))
        && face_occluded(c, apron_cull(palette, apron[base + 18]))
        && face_occluded(c, apron_cull(palette, apron[base - 18]))
}

/// Mesh one 16³ sub-chunk whose interior blocks are all `Air | FastOpaqueCube`.
#[allow(clippy::too_many_arguments)]
fn mesh_subchunk_16_fast(
    palette: &[PaletteEntry],
    apron: &[u32],
    sub_offset: [i32; 3],
    chunk_origin: [f32; 3],
    inv_scale: f32,
    ao_enabled: bool,
    ao_intensity: f32,
    mask: &mut [Option<FaceKey>],
    builder: &mut LayerBuilder,
) -> Result<()> {
    let cell = |lx: usize, ly: usize, lz: usize| -> u32 { apron[(ly * 18 + lz) * 18 + lx] };
    let is_opaque = |lx: usize, ly: usize, lz: usize| -> u8 {
        (apron_cull(palette, cell(lx, ly, lz)) == CULL_OPAQUE) as u8
    };

    for dir in DIRS {
        let di = dir_index(dir);
        let (dnx, dny, dnz): (isize, isize, isize) = match dir {
            Direction::Up => (0, 1, 0),
            Direction::Down => (0, -1, 0),
            Direction::North => (0, 0, -1),
            Direction::South => (0, 0, 1),
            Direction::West => (-1, 0, 0),
            Direction::East => (1, 0, 0),
        };
        let ao_offsets = get_ao_neighbors(dir);

        for layer in 0..16usize {
            let mut any = false;
            mask[..16 * 16].fill(None);
            for v in 0..16usize {
                for u in 0..16usize {
                    let (lx, ly, lz) = match dir {
                        Direction::Up | Direction::Down => (u + 1, layer + 1, v + 1),
                        Direction::North | Direction::South => (u + 1, v + 1, layer + 1),
                        Direction::West | Direction::East => (layer + 1, v + 1, u + 1),
                    };
                    let idx = cell(lx, ly, lz);
                    if idx == u32::MAX {
                        continue;
                    }
                    let MeshKind::FastOpaqueCube(faces) = palette[idx as usize].kind else {
                        continue;
                    };
                    let nlx = (lx as isize + dnx) as usize;
                    let nly = (ly as isize + dny) as usize;
                    let nlz = (lz as isize + dnz) as usize;
                    if apron_cull(palette, cell(nlx, nly, nlz)) == CULL_OPAQUE {
                        continue;
                    }
                    let face = faces[di];
                    let ao = if ao_enabled {
                        [0, 1, 2, 3].map(|ci| {
                            let (s1, s2, co) = ao_offsets[ci];
                            let a1 = is_opaque(
                                (lx as isize + s1[0] as isize) as usize,
                                (ly as isize + s1[1] as isize) as usize,
                                (lz as isize + s1[2] as isize) as usize,
                            );
                            let a2 = is_opaque(
                                (lx as isize + s2[0] as isize) as usize,
                                (ly as isize + s2[1] as isize) as usize,
                                (lz as isize + s2[2] as isize) as usize,
                            );
                            let ac = is_opaque(
                                (lx as isize + co[0] as isize) as usize,
                                (ly as isize + co[1] as isize) as usize,
                                (lz as isize + co[2] as isize) as usize,
                            );
                            vertex_ao(a1, a2, ac)
                        })
                    } else {
                        [3, 3, 3, 3]
                    };
                    mask[v * 16 + u] = Some(FaceKey {
                        tile_id: face.tile_id,
                        tint: face.tint_rgb,
                        ao,
                    });
                    any = true;
                }
            }
            if any {
                greedy_emit_slice(
                    dir,
                    layer as i32,
                    16,
                    &mut mask[..16 * 16],
                    sub_offset,
                    1,
                    chunk_origin,
                    inv_scale,
                    ao_intensity,
                    builder,
                )?;
            }
        }
    }
    Ok(())
}

/// Mesh one 16³ sub-chunk containing complex blocks/entities by handing ONLY
/// exposed interior blocks + their immediate 1-block apron to `schematic-mesher`,
/// keeping only triangles whose centroid lies inside the 16³ sub-chunk.
#[allow(clippy::too_many_arguments)]
fn mesh_subchunk_16_complex(
    job: &RegionJob<'_>,
    apron: &[u32],
    bx: i32,
    by: i32,
    bz: i32,
    chunk_origin: [f32; 3],
    inv_scale: f32,
    mesher: &Mesher,
    opaque: &mut LayerBuilder,
    cutout: &mut LayerBuilder,
    transparent: &mut LayerBuilder,
) -> Result<()> {
    let mut blocks: Vec<(MesherBlockPosition, u32)> = Vec::new();
    let mut extra_palette: Vec<InputBlock> = Vec::new();
    let base_pal_len = job.inputs.len() as u32;
    let mut bmin = [f32::MAX; 3];
    let mut bmax = [f32::MIN; 3];

    let mut push_block = |wx: i32, wy: i32, wz: i32, idx: u32| {
        blocks.push((MesherBlockPosition::new(wx, wy, wz), idx));
        bmin[0] = bmin[0].min(wx as f32);
        bmin[1] = bmin[1].min(wy as f32);
        bmin[2] = bmin[2].min(wz as f32);
        bmax[0] = bmax[0].max(wx as f32 + 1.0);
        bmax[1] = bmax[1].max(wy as f32 + 1.0);
        bmax[2] = bmax[2].max(wz as f32 + 1.0);
    };

    // Check whether any entity lies in this 16³ sub-chunk.
    let mut subchunk_entities: Vec<(i32, i32, i32, InputBlock)> = Vec::new();
    for entity in &job.region.entities {
        let ex = entity.position.0.floor() as i32;
        let ey = entity.position.1.floor() as i32;
        let ez = entity.position.2.floor() as i32;
        if ex >= bx && ex < bx + 16 && ey >= by && ey < by + 16 && ez >= bz && ez < bz + 16 {
            subchunk_entities.push((ex, ey, ez, entity_to_input_block(entity)));
        }
    }
    let has_entities = !subchunk_entities.is_empty();

    // Classify every cell in the 18³ apron and mark the 3×3×3 neighborhood of
    // every exposed interior block as needed in `SubChunkBlockSource`.
    // - Exposed interior blocks and interior air cells are `CELL_KEEP` so faces
    //   of overhanging models that extend into adjacent air cells are never dropped.
    // - Buried interior helper blocks and non-air apron blocks are `CELL_DROP` so
    //   their own faces are discarded while still providing exact culling, AO, and
    //   fluid corner heights to adjacent exposed blocks.
    // - Apron air cells are `CELL_APRON_AIR`, kept when this sub-chunk contains an
    //   overhanging block or entity (while overhanging non-culling blocks are kept
    //   out of neighbor aprons so border overhangs are emitted exactly once).
    let mut cell_state = [CELL_KEEP; 18 * 18 * 18];
    let mut needed = [false; 18 * 18 * 18];
    let mut any_exposed = has_entities;
    let mut any_interior_overhang = has_entities;

    for ly in 0..18usize {
        let wy = by - 1 + ly as i32;
        for lz in 0..18usize {
            let wz = bz - 1 + lz as i32;
            let row = (ly * 18 + lz) * 18;
            for lx in 0..18usize {
                let idx = apron[row + lx];
                let is_air = idx == u32::MAX || matches!(job.palette[idx as usize].kind, MeshKind::Air);
                let inside = (1..=16).contains(&lx)
                    && (1..=16).contains(&ly)
                    && (1..=16).contains(&lz);
                if !inside {
                    cell_state[row + lx] = if is_air { CELL_APRON_AIR } else { CELL_DROP };
                    continue;
                }
                if is_air {
                    cell_state[row + lx] = CELL_KEEP;
                    continue;
                }
                let wx = bx - 1 + lx as i32;
                let has_head = job.head_overrides.contains_key(&(wx, wy, wz));
                let is_exp = has_head || !is_buried_in_apron(&job.palette, apron, lx, ly, lz);
                if is_exp {
                    cell_state[row + lx] = CELL_KEEP;
                    any_exposed = true;
                    if has_head || job.palette[idx as usize].has_overhang {
                        any_interior_overhang = true;
                    }
                    for ny in (ly - 1)..=(ly + 1) {
                        for nz in (lz - 1)..=(lz + 1) {
                            let nrow = (ny * 18 + nz) * 18;
                            needed[nrow + lx - 1] = true;
                            needed[nrow + lx] = true;
                            needed[nrow + lx + 1] = true;
                        }
                    }
                } else {
                    cell_state[row + lx] = CELL_DROP;
                }
            }
        }
    }

    if !any_exposed {
        return Ok(());
    }

    // Collect every needed non-air block from the 18³ apron.
    for ly in 0..18usize {
        let wy = by - 1 + ly as i32;
        for lz in 0..18usize {
            let wz = bz - 1 + lz as i32;
            let row = (ly * 18 + lz) * 18;
            for lx in 0..18usize {
                if !needed[row + lx] {
                    continue;
                }
                let idx = apron[row + lx];
                if idx == u32::MAX || matches!(job.palette[idx as usize].kind, MeshKind::Air) {
                    continue;
                }
                let wx = bx - 1 + lx as i32;
                let inside = (1..=16).contains(&lx)
                    && (1..=16).contains(&ly)
                    && (1..=16).contains(&lz);
                if !inside
                    && job.palette[idx as usize].has_overhang
                    && job.palette[idx as usize].cull == CULL_EMPTY
                {
                    continue;
                }
                let final_idx = if inside {
                    if let Some(head) = job.head_overrides.get(&(wx, wy, wz)) {
                        let ei = base_pal_len + extra_palette.len() as u32;
                        extra_palette.push(head.clone());
                        ei
                    } else {
                        idx
                    }
                } else {
                    idx
                };
                push_block(wx, wy, wz, final_idx);
            }
        }
    }

    // Add entities located in this 16³ sub-chunk and ensure their cell is kept.
    for (ex, ey, ez, input) in subchunk_entities {
        let lx = (ex - bx + 1) as usize;
        let ly = (ey - by + 1) as usize;
        let lz = (ez - bz + 1) as usize;
        if lx < 18 && ly < 18 && lz < 18 {
            cell_state[(ly * 18 + lz) * 18 + lx] = CELL_KEEP;
        }
        let ei = base_pal_len + extra_palette.len() as u32;
        extra_palette.push(input);
        push_block(ex, ey, ez, ei);
    }

    if blocks.is_empty() {
        return Ok(());
    }

    let source = SubChunkBlockSource {
        blocks,
        palette: &job.inputs,
        extra_palette,
        bounds: MesherBoundingBox::new(bmin, bmax),
    };
    let output = mesher
        .mesh(&source)
        .map_err(|e| MeshError::Meshing(e.to_string()))?;

    let sub_origin = [bx, by, bz];
    opaque.push_mesher_layer(
        &output.opaque_mesh,
        chunk_origin,
        inv_scale,
        sub_origin,
        &cell_state,
        any_interior_overhang,
    )?;
    cutout.push_mesher_layer(
        &output.cutout_mesh,
        chunk_origin,
        inv_scale,
        sub_origin,
        &cell_state,
        any_interior_overhang,
    )?;
    transparent.push_mesher_layer(
        &output.transparent_mesh,
        chunk_origin,
        inv_scale,
        sub_origin,
        &cell_state,
        any_interior_overhang,
    )?;
    Ok(())
}

/// Coarse LOD (`lod_step >= 2`) macro-chunk meshing: samples one representative
/// block per `s × s × s` cell into a reused 34³ apron and greedy-meshes cubes.
#[allow(clippy::too_many_arguments)]
fn mesh_macro_chunk_lod(
    job: &RegionJob<'_>,
    mx: usize,
    my: usize,
    mz: usize,
    lod_step: u32,
    apron34: &mut [u32],
    mask: &mut [Option<FaceKey>],
    ao_enabled: bool,
    ao_intensity: f32,
) -> Result<Option<CompactChunkMesh>> {
    let s = lod_step as i32;
    let base_x = job.region_min.0 + (mx as i32) * 32 * s;
    let base_y = job.region_min.1 + (my as i32) * 32 * s;
    let base_z = job.region_min.2 + (mz as i32) * 32 * s;
    let bbox = job.region.get_bounding_box();
    let storage = job.region.storage();

    // Sample 34×34×34 coarse grid: check cell center first, falling back to
    // the base corner `(x0, y0, z0)` so 1-block-thick floors/walls stay visible.
    apron34.fill(u32::MAX);
    let mut any_non_air = false;
    let half = s / 2;
    for ly in 0..34usize {
        let y0 = base_y + (ly as i32 - 1) * s;
        if y0 > bbox.max.1 || y0 + s - 1 < bbox.min.1 {
            continue;
        }
        let wy_mid = (y0 + half).clamp(bbox.min.1, bbox.max.1);
        let wy_lo = y0.clamp(bbox.min.1, bbox.max.1);
        for lz in 0..34usize {
            let z0 = base_z + (lz as i32 - 1) * s;
            if z0 > bbox.max.2 || z0 + s - 1 < bbox.min.2 {
                continue;
            }
            let wz_mid = (z0 + half).clamp(bbox.min.2, bbox.max.2);
            let wz_lo = z0.clamp(bbox.min.2, bbox.max.2);
            let row_base = (ly * 34 + lz) * 34;
            for lx in 0..34usize {
                let x0 = base_x + (lx as i32 - 1) * s;
                if x0 > bbox.max.0 || x0 + s - 1 < bbox.min.0 {
                    continue;
                }
                let wx_mid = (x0 + half).clamp(bbox.min.0, bbox.max.0);
                let mut idx = storage.get(wx_mid, wy_mid, wz_mid);
                if matches!(job.palette[idx as usize].kind, MeshKind::Air) {
                    let wx_lo = x0.clamp(bbox.min.0, bbox.max.0);
                    idx = storage.get(wx_lo, wy_lo, wz_lo);
                }
                if !matches!(job.palette[idx as usize].kind, MeshKind::Air) {
                    apron34[row_base + lx] = idx;
                    if (1..=32).contains(&lx) && (1..=32).contains(&ly) && (1..=32).contains(&lz) {
                        any_non_air = true;
                    }
                }
            }
        }
    }
    if !any_non_air {
        return Ok(None);
    }

    let chunk_origin = [
        base_x as f32 - 0.5,
        base_y as f32 - 0.5,
        base_z as f32 - 0.5,
    ];
    let pos_scale = (s as f32) / 512.0;
    let inv_scale = 1.0 / pos_scale;
    let mut opaque = LayerBuilder::new();

    let cell = |lx: usize, ly: usize, lz: usize| -> u32 { apron34[(ly * 34 + lz) * 34 + lx] };
    let is_solid = |lx: usize, ly: usize, lz: usize| -> u8 { (cell(lx, ly, lz) != u32::MAX) as u8 };

    for dir in DIRS {
        let (dnx, dny, dnz): (isize, isize, isize) = match dir {
            Direction::Up => (0, 1, 0),
            Direction::Down => (0, -1, 0),
            Direction::North => (0, 0, -1),
            Direction::South => (0, 0, 1),
            Direction::West => (-1, 0, 0),
            Direction::East => (1, 0, 0),
        };
        let ao_offsets = get_ao_neighbors(dir);
        for layer in 0..32usize {
            let mut any = false;
            mask[..32 * 32].fill(None);
            for v in 0..32usize {
                for u in 0..32usize {
                    let (lx, ly, lz) = match dir {
                        Direction::Up | Direction::Down => (u + 1, layer + 1, v + 1),
                        Direction::North | Direction::South => (u + 1, v + 1, layer + 1),
                        Direction::West | Direction::East => (layer + 1, v + 1, u + 1),
                    };
                    let idx = cell(lx, ly, lz);
                    if idx == u32::MAX {
                        continue;
                    }
                    let nlx = (lx as isize + dnx) as usize;
                    let nly = (ly as isize + dny) as usize;
                    let nlz = (lz as isize + dnz) as usize;
                    if cell(nlx, nly, nlz) != u32::MAX {
                        continue;
                    }
                    let Some(face) = job.palette[idx as usize].lod_face else {
                        continue;
                    };
                    let ao = if ao_enabled {
                        [0, 1, 2, 3].map(|ci| {
                            let (s1, s2, co) = ao_offsets[ci];
                            vertex_ao(
                                is_solid(
                                    (lx as isize + s1[0] as isize) as usize,
                                    (ly as isize + s1[1] as isize) as usize,
                                    (lz as isize + s1[2] as isize) as usize,
                                ),
                                is_solid(
                                    (lx as isize + s2[0] as isize) as usize,
                                    (ly as isize + s2[1] as isize) as usize,
                                    (lz as isize + s2[2] as isize) as usize,
                                ),
                                is_solid(
                                    (lx as isize + co[0] as isize) as usize,
                                    (ly as isize + co[1] as isize) as usize,
                                    (lz as isize + co[2] as isize) as usize,
                                ),
                            )
                        })
                    } else {
                        [3, 3, 3, 3]
                    };
                    mask[v * 32 + u] = Some(FaceKey {
                        tile_id: face.tile_id,
                        tint: face.tint_rgb,
                        ao,
                    });
                    any = true;
                }
            }
            if any {
                greedy_emit_slice(
                    dir,
                    layer as i32,
                    32,
                    &mut mask[..32 * 32],
                    [0, 0, 0],
                    s,
                    chunk_origin,
                    inv_scale,
                    ao_intensity,
                    &mut opaque,
                )?;
            }
        }
    }

    let (batches, bmin, bmax) = opaque.finish()?;
    if batches.is_empty() {
        return Ok(None);
    }
    Ok(Some(CompactChunkMesh {
        origin: chunk_origin,
        pos_scale,
        bounds_min: bmin,
        bounds_max: bmax,
        opaque: batches,
        cutout: Vec::new(),
        transparent: Vec::new(),
    }))
}

impl CompactChunkStream<'_> {
    /// Mesh one macro-chunk; None if it has no visible geometry.
    fn mesh_macro_chunk(
        &self,
        region: usize,
        chunk: usize,
        scratch: &mut Scratch,
    ) -> Result<Option<CompactChunkMesh>> {
        let job = &self.regions[region];
        let (nx, _, nz) = job.macro_dims;
        let (mx, my, mz) = (chunk % nx, chunk / (nx * nz), (chunk / nx) % nz);
        if self.lod_step > 1 {
            return mesh_macro_chunk_lod(
                job,
                mx,
                my,
                mz,
                self.lod_step,
                &mut scratch.apron34,
                &mut scratch.mask,
                self.mesher_config.ambient_occlusion,
                self.mesher_config.ao_intensity,
            );
        }

        // Full 1:1 detail: one 32³ macro-chunk composed of 2×2×2 16³ sub-chunks.
        let rmin = job.region_min;
        let base_x = rmin.0 + (mx as i32) * 32;
        let base_y = rmin.1 + (my as i32) * 32;
        let base_z = rmin.2 + (mz as i32) * 32;
        let chunk_origin = [
            base_x as f32 - 0.5,
            base_y as f32 - 0.5,
            base_z as f32 - 0.5,
        ];
        let pos_scale = 1.0 / 512.0;
        let inv_scale = 512.0;

        let mut opaque = LayerBuilder::new();
        let mut cutout = LayerBuilder::new();
        let mut transparent = LayerBuilder::new();

        for sy in 0..2 {
            for sz in 0..2 {
                for sx in 0..2 {
                    let bx = base_x + sx * 16;
                    let by = base_y + sy * 16;
                    let bz = base_z + sz * 16;
                    let rmax = job.region_max;
                    if bx > rmax.0 || by > rmax.1 || bz > rmax.2 {
                        continue;
                    }
                    if can_skip_subchunk_16(job, bx, by, bz) {
                        continue;
                    }

                    fill_apron_18(
                        job.region,
                        bx,
                        by,
                        bz,
                        &mut scratch.apron18,
                    );

                    // Decide whether this 16³ sub-chunk needs `schematic-mesher`
                    // (contains any exposed Complex block, block entity, or entity).
                    let mut has_complex = !job.special_subchunks.is_empty()
                        && job.special_subchunks.contains(&(bx.div_euclid(16), by.div_euclid(16), bz.div_euclid(16)));
                    let mut has_any = has_complex;

                    if !has_complex {
                        let pal = &job.palette;
                        'scan: for ly in 1..=16usize {
                            for lz in 1..=16usize {
                                let row = (ly * 18 + lz) * 18;
                                for lx in 1..=16usize {
                                    let id = scratch.apron18[row + lx];
                                    if id == u32::MAX {
                                        continue;
                                    }
                                    match pal[id as usize].kind {
                                        MeshKind::Air => {}
                                        MeshKind::FastOpaqueCube(_) => has_any = true,
                                        MeshKind::Complex => {
                                            // Only trigger complex path if this block is exposed!
                                            if !is_buried_in_apron(pal, &scratch.apron18, lx, ly, lz) {
                                                has_complex = true;
                                                has_any = true;
                                                break 'scan;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if !has_any {
                        continue;
                    }

                    if has_complex {
                        mesh_subchunk_16_complex(
                            job,
                            &scratch.apron18,
                            bx,
                            by,
                            bz,
                            chunk_origin,
                            inv_scale,
                            self.complex_mesher(),
                            &mut opaque,
                            &mut cutout,
                            &mut transparent,
                        )?;
                    } else {
                        mesh_subchunk_16_fast(
                            &job.palette,
                            &scratch.apron18,
                            [sx * 16, sy * 16, sz * 16],
                            chunk_origin,
                            inv_scale,
                            self.mesher_config.ambient_occlusion,
                            self.mesher_config.ao_intensity,
                            &mut scratch.mask,
                            &mut opaque,
                        )?;
                    }
                }
            }
        }

        let (op_b, op_min, op_max) = opaque.finish()?;
        let (cu_b, cu_min, cu_max) = cutout.finish()?;
        let (tr_b, tr_min, tr_max) = transparent.finish()?;

        if op_b.is_empty() && cu_b.is_empty() && tr_b.is_empty() {
            return Ok(None);
        }

        let mut bmin = [f32::MAX; 3];
        let mut bmax = [f32::MIN; 3];
        for (mn, mx) in [(op_min, op_max), (cu_min, cu_max), (tr_min, tr_max)] {
            if mn[0] <= mx[0] {
                for i in 0..3 {
                    bmin[i] = bmin[i].min(mn[i]);
                    bmax[i] = bmax[i].max(mx[i]);
                }
            }
        }

        Ok(Some(CompactChunkMesh {
            origin: chunk_origin,
            pos_scale,
            bounds_min: bmin,
            bounds_max: bmax,
            opaque: op_b,
            cutout: cu_b,
            transparent: tr_b,
        }))
    }
}

impl Iterator for CompactChunkStream<'_> {
    type Item = Result<CompactChunkMesh>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.ready.is_empty() {
            if !self.refill() {
                return None;
            }
        }
        self.ready.pop_front()
    }
}

/// Create a streaming compact chunk iterator for `schematic`.
///
/// `lod_step = 1` produces full 1:1 block detail (exact greedy full cubes +
/// exact `schematic-mesher` complex/transparent/cutout/entity geometry).
/// `lod_step = 2 | 4 | 8` produces a coarse downsampled shell for graceful
/// degradation on gigantic or high-entropy noisy builds.
pub fn stream_compact_chunks<'a>(
    schematic: &'a UniversalSchematic,
    pack: &'a ResourcePackSource,
    config: &MeshConfig,
    lod_step: u32,
) -> Result<CompactChunkStream<'a>> {
    let lod_step = lod_step.max(1);
    let mesher_config = config.to_mesher_config();
    let (atlas, _) = build_shared_atlas_fast(schematic, pack, config)?;
    let atlas_stub = TextureAtlas {
        width: atlas.width,
        height: atlas.height,
        pixels: Vec::new(),
        regions: atlas.regions.clone(),
    };
    let mut tiles = TileTable::new();
    let mut regions = Vec::new();

    for region in schematic.regions_by_name() {
        if region.is_empty() && region.entities.is_empty() {
            continue;
        }
        let (palette, inputs) =
            classify_region_palette(region, &pack.pack, &mesher_config, &atlas, &mut tiles);
        let head_overrides: HashMap<(i32, i32, i32), InputBlock> =
            player_heads::player_head_inputs(region).into_iter().collect();
        let mut special_subchunks = HashSet::new();
        for &(x, y, z) in head_overrides.keys() {
            special_subchunks.insert((x.div_euclid(16), y.div_euclid(16), z.div_euclid(16)));
        }
        for (pos, _) in region.block_entities.iter() {
            special_subchunks.insert((
                pos.0.div_euclid(16),
                pos.1.div_euclid(16),
                pos.2.div_euclid(16),
            ));
        }
        for entity in &region.entities {
            let ex = entity.position.0.floor() as i32;
            let ey = entity.position.1.floor() as i32;
            let ez = entity.position.2.floor() as i32;
            special_subchunks.insert((ex.div_euclid(16), ey.div_euclid(16), ez.div_euclid(16)));
        }

        // Anchor the 32³ macro grid to `storage.chunked_grid_info().origin` when
        // chunked so every 16³ sub-chunk aligns 1:1 with storage's 16³ chunks!
        let bbox = region.get_bounding_box();
        let aligned_min = if let Some((origin, _)) = region.storage().chunked_grid_info() {
            origin
        } else {
            bbox.min
        };
        let span = 32 * lod_step as i64;
        let count_axis = |lo: i32, hi: i32| -> usize {
            let len = (hi as i64 - lo as i64 + 1).max(0);
            ((len + span - 1) / span) as usize
        };
        let macro_dims = (
            count_axis(aligned_min.0, bbox.max.0),
            count_axis(aligned_min.1, bbox.max.1),
            count_axis(aligned_min.2, bbox.max.2),
        );

        regions.push(RegionJob {
            region,
            palette,
            inputs,
            head_overrides,
            special_subchunks,
            region_min: aligned_min,
            region_max: bbox.max,
            macro_dims,
        });
    }

    Ok(CompactChunkStream {
        pack,
        mesher_config,
        atlas: Some(atlas),
        atlas_stub,
        tile_rects: tiles.rects,
        complex_mesher: OnceLock::new(),
        lod_step,
        regions,
        region_idx: 0,
        macro_cursor: 0,
        ready: VecDeque::new(),
        scratch: Vec::new(),
    })
}

/// Exposed-only block collector for `mesh_chunks` / `mesh_chunks_parallel` /
/// `mesh_by_chunk`: skips uniform air and uniform buried interior 16³ chunks in
/// O(1), and skips buried interior blocks inside surface chunks using direct
/// storage neighbor lookups. Blocks are palette indices, grouped by output chunk.
pub(super) struct ExposedBlocks {
    chunk_size: i32,
    palette: Vec<InputBlock>,
    chunks: Vec<(ChunkCoord, Vec<MeshBlock>)>,
    chunk_ids: FxHashMap<ChunkCoord, usize>,
    /// Entities, added at the end where no block took their cell.
    entities: Vec<MeshBlock>,
}

type ChunkCoord = (i32, i32, i32);

impl ExposedBlocks {
    pub fn new(chunk_size: i32) -> Self {
        Self {
            chunk_size: chunk_size.max(1),
            palette: Vec::new(),
            chunks: Vec::new(),
            chunk_ids: FxHashMap::default(),
            entities: Vec::new(),
        }
    }

    /// Index into `chunks` of the output chunk holding `pos`.
    fn chunk_of(&mut self, pos: MesherBlockPosition) -> usize {
        let coord = (
            pos.x.div_euclid(self.chunk_size),
            pos.y.div_euclid(self.chunk_size),
            pos.z.div_euclid(self.chunk_size),
        );
        *self.chunk_ids.entry(coord).or_insert_with(|| {
            self.chunks.push((coord, Vec::new()));
            self.chunks.len() - 1
        })
    }

    /// The palette and the non-empty chunks sorted by coordinate, each with its
    /// blocks sorted by position.
    pub fn finish(mut self) -> (Vec<InputBlock>, Vec<(ChunkCoord, Vec<MeshBlock>)>) {
        for (_, blocks) in &mut self.chunks {
            super::sort_blocks(blocks);
        }
        for (pos, index) in std::mem::take(&mut self.entities) {
            let chunk = self.chunk_of(pos);
            let blocks = &mut self.chunks[chunk].1;
            let key = |p: &MesherBlockPosition| (p.x, p.y, p.z);
            if let Err(at) = blocks.binary_search_by_key(&key(&pos), |(p, _)| key(p)) {
                blocks.insert(at, (pos, index));
            }
        }
        self.chunks.sort_unstable_by_key(|(coord, _)| *coord);
        (self.palette, self.chunks)
    }

    pub fn add_region(&mut self, region: &Region, pack: &ResourcePack, cull_occluded: bool) {
        if region.is_empty() && region.entities.is_empty() {
            return;
        }
        let state_resolver = StateResolver::new(pack);
        let model_resolver = ModelResolver::new(pack);

        let mut cull_table = Vec::with_capacity(region.palette.len());
        let mut is_air_table = Vec::with_capacity(region.palette.len());
        let palette_base = self.palette.len() as u32;
        for state in &region.palette {
            let input = block_state_to_input_block(state);
            if is_air_name(&state.name) {
                is_air_table.push(true);
                cull_table.push(CULL_EMPTY);
                self.palette.push(input);
                continue;
            }
            is_air_table.push(false);
            let tg = transparent_group_id(&state.name);
            let cull = if tg != 0 {
                tg
            } else if FluidState::from_block(&input).is_some() {
                CULL_EMPTY
            } else if let Ok(variants) = state_resolver.resolve(&input) {
                if !variants.is_empty()
                    && variants.iter().all(|v| {
                        model_resolver
                            .resolve(&v.model_location())
                            .is_ok_and(|m| is_full_cube_model(&m))
                    })
                {
                    CULL_OPAQUE
                } else {
                    CULL_EMPTY
                }
            } else {
                CULL_EMPTY
            };
            cull_table.push(cull);
            self.palette.push(input);
        }

        let bbox = region.get_bounding_box();
        let storage = region.storage();
        let mut apron = vec![u32::MAX; 18 * 18 * 18];

        let (origin, dims) = if let Some((o, d)) = storage.chunked_grid_info() {
            (o, d)
        } else {
            let (w, h, l) = bbox.get_dimensions();
            (
                bbox.min,
                (
                    (w as usize).div_ceil(16),
                    (h as usize).div_ceil(16),
                    (l as usize).div_ceil(16),
                ),
            )
        };

        let chunk_cull = |cx: isize, cy: isize, cz: isize| -> Option<u8> {
            if cx < 0
                || cy < 0
                || cz < 0
                || cx as usize >= dims.0
                || cy as usize >= dims.1
                || cz as usize >= dims.2
            {
                return Some(CULL_EMPTY);
            }
            let bx = origin.0 + (cx as i32) * 16;
            let by = origin.1 + (cy as i32) * 16;
            let bz = origin.2 + (cz as i32) * 16;
            match storage.chunk_ref(cx as usize, cy as usize, cz as usize)? {
                ChunkRef::Uniform(u) => {
                    let c = cull_table.get(u as usize).copied().unwrap_or(CULL_EMPTY);
                    if c == CULL_EMPTY {
                        Some(CULL_EMPTY)
                    } else if bx >= bbox.min.0
                        && bx + 15 <= bbox.max.0
                        && by >= bbox.min.1
                        && by + 15 <= bbox.max.1
                        && bz >= bbox.min.2
                        && bz + 15 <= bbox.max.2
                    {
                        Some(c)
                    } else {
                        None
                    }
                }
                ChunkRef::NonUniform => None,
            }
        };

        for cy in 0..dims.1 {
            for cz in 0..dims.2 {
                for cx in 0..dims.0 {
                    if let Some(mc) = chunk_cull(cx as isize, cy as isize, cz as isize) {
                        if mc == CULL_EMPTY {
                            continue;
                        }
                        // Only skip uniform opaque chunks deep inside solid opaque volumes;
                        // uniform transparent chunks may border exposed transparent blocks
                        // that need their neighbor present to cull inner faces.
                        if cull_occluded && mc == CULL_OPAQUE {
                            let (ix, iy, iz) = (cx as isize, cy as isize, cz as isize);
                            if chunk_cull(ix + 1, iy, iz) == Some(CULL_OPAQUE)
                                && chunk_cull(ix - 1, iy, iz) == Some(CULL_OPAQUE)
                                && chunk_cull(ix, iy + 1, iz) == Some(CULL_OPAQUE)
                                && chunk_cull(ix, iy - 1, iz) == Some(CULL_OPAQUE)
                                && chunk_cull(ix, iy, iz + 1) == Some(CULL_OPAQUE)
                                && chunk_cull(ix, iy, iz - 1) == Some(CULL_OPAQUE)
                            {
                                continue;
                            }
                        }
                    }
                    let bx = origin.0 + (cx as i32) * 16;
                    let by = origin.1 + (cy as i32) * 16;
                    let bz = origin.2 + (cz as i32) * 16;
                    fill_apron_18(region, bx, by, bz, &mut apron);
                    for ly in 1..=16usize {
                        let wy = by - 1 + ly as i32;
                        for lz in 1..=16usize {
                            let wz = bz - 1 + lz as i32;
                            let row = (ly * 18 + lz) * 18;
                            let mut current: Option<(i32, usize)> = None;
                            for lx in 1..=16usize {
                                let id = apron[row + lx];
                                if id == u32::MAX || is_air_table[id as usize] {
                                    continue;
                                }
                                let c = cull_table[id as usize];
                                // Only drop fully opaque interior blocks surrounded by 6 opaque
                                // blocks; keep transparent blocks so neighbors cull inner faces.
                                if cull_occluded && c == CULL_OPAQUE {
                                    let nc = |v: u32| {
                                        if v == u32::MAX {
                                            CULL_EMPTY
                                        } else {
                                            cull_table[v as usize]
                                        }
                                    };
                                    if nc(apron[row + lx + 1]) == CULL_OPAQUE
                                        && nc(apron[row + lx - 1]) == CULL_OPAQUE
                                        && nc(apron[row + 18 + lx]) == CULL_OPAQUE
                                        && nc(apron[row - 18 + lx]) == CULL_OPAQUE
                                        && nc(apron[row + 18 * 18 + lx]) == CULL_OPAQUE
                                        && nc(apron[row - 18 * 18 + lx]) == CULL_OPAQUE
                                    {
                                        continue;
                                    }
                                }
                                let wx = bx - 1 + lx as i32;
                                // Runs along X stay in one output chunk for
                                // `chunk_size` cells: look the chunk up once per run.
                                let run = wx.div_euclid(self.chunk_size);
                                let chunk = match current {
                                    Some((r, chunk)) if r == run => chunk,
                                    _ => {
                                        let pos = MesherBlockPosition::new(wx, wy, wz);
                                        let chunk = self.chunk_of(pos);
                                        current = Some((run, chunk));
                                        chunk
                                    }
                                };
                                self.chunks[chunk]
                                    .1
                                    .push((MesherBlockPosition::new(wx, wy, wz), palette_base + id));
                            }
                        }
                    }
                }
            }
        }

        // Player heads with a profile replace their plain block-state input.
        for ((x, y, z), input) in player_heads::player_head_inputs(region) {
            let pos = MesherBlockPosition::new(x, y, z);
            let chunk = self.chunk_of(pos);
            self.chunks[chunk].1.push((pos, self.palette.len() as u32));
            self.palette.push(input);
        }

        for entity in &region.entities {
            self.entities
                .push((super::entity_block_position(entity), self.palette.len() as u32));
            self.palette.push(entity_to_input_block(entity));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_stream_skips_interior_and_greedy_meshes_solid_box() {
        let mut schem = UniversalSchematic::new("BigStone".to_string());
        // 64x64x64 = 262,144 stone blocks; only outer 6 faces should be meshed!
        schem.fill_cuboid_str((0, 0, 0), (63, 63, 63), "minecraft:stone");
        let pack = ResourcePackSource::builtin_procedural();
        let mut stream = schem
            .stream_compact_chunks(&pack, &MeshConfig::default(), 1)
            .unwrap();
        let atlas = stream.take_atlas().expect("shared atlas");
        assert!(atlas.width > 0 && atlas.height > 0);
        assert!(!stream.tile_rects().is_empty());

        let chunks: Vec<_> = stream.map(|r| r.unwrap()).collect();
        assert!(!chunks.is_empty());
        let total_tris: usize = chunks.iter().map(|c| c.total_triangles()).sum();
        // 64x64x64 across 2x2x2 32³ macro-chunks = 2x2x2x6 faces = 4x6 = 24 outer 16x16 sub-faces * 2 tris = 48..96 tris!
        // Without greedy meshing it would be 6 * 64 * 64 * 2 = 49,152 tris!
        assert!(
            total_tris <= 256,
            "expected heavy greedy compression on flat 64^3 cube, got {total_tris} tris"
        );
    }

    #[test]
    fn quads_from_the_mesher_share_vertices_across_batches() {
        // More quads than one u16-indexed batch can hold.
        let mut layer = MeshLayer::new();
        for quad in 0..20_000u32 {
            let y = (quad % 16) as f32;
            for corner in [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
                layer.positions.push([corner[0], y, corner[1]]);
                layer.normals.push([0.0, 1.0, 0.0]);
                layer.uvs.push(corner);
                layer.colors.push([1.0; 4]);
            }
            layer.indices.extend([0, 1, 2, 0, 2, 3].map(|i| quad * 4 + i));
        }
        let mut builder = LayerBuilder::new();
        let keep_all = [CELL_KEEP; 18 * 18 * 18];
        builder
            .push_mesher_layer(&layer, [0.0; 3], 512.0, [0; 3], &keep_all, true)
            .unwrap();
        let (batches, _, _) = builder.finish().unwrap();
        assert!(batches.len() > 1);

        let vertices: usize = batches.iter().map(|b| b.vertices.len()).sum();
        // At most one quad per batch boundary is cut in two.
        assert!(vertices <= layer.positions.len() + 2 * batches.len(), "{vertices}");
        let drawn = batches
            .iter()
            .flat_map(|b| b.indices.iter().map(|&i| b.vertices[i as usize].pos));
        let expected = layer
            .indices
            .iter()
            .map(|&i| layer.positions[i as usize].map(|v| (v * 512.0) as i16));
        assert!(drawn.eq(expected));
    }

    #[test]
    fn compact_stream_handles_mixed_complex_blocks_and_lod() {
        let mut schem = UniversalSchematic::new("Mixed".to_string());
        schem.fill_cuboid_str((0, 0, 0), (15, 0, 15), "minecraft:stone");
        let _ = schem.set_block_from_string(4, 1, 4, "minecraft:oak_stairs[facing=north]");
        let _ = schem.set_block_from_string(5, 1, 4, "minecraft:glass");
        let _ = schem.set_block_from_string(6, 1, 4, "minecraft:water[level=0]");
        let _ = schem.set_block_from_string(7, 1, 4, "minecraft:oak_leaves[persistent=true]");
        let pack = ResourcePackSource::builtin_procedural();

        let mut stream = schem
            .stream_compact_chunks(&pack, &MeshConfig::default(), 1)
            .unwrap();
        let _atlas = stream.take_atlas().unwrap();
        let chunks: Vec<_> = stream.map(|r| r.unwrap()).collect();
        assert!(!chunks.is_empty());
        assert!(chunks.iter().any(|c| !c.opaque.is_empty()));
        assert!(chunks.iter().any(|c| !c.transparent.is_empty() || !c.cutout.is_empty()));

        // Coarse LOD=2 must also succeed cleanly
        let mut lod_stream = schem
            .stream_compact_chunks(&pack, &MeshConfig::default(), 2)
            .unwrap();
        let _ = lod_stream.take_atlas().unwrap();
        let lod_chunks: Vec<_> = lod_stream.map(|r| r.unwrap()).collect();
        assert!(!lod_chunks.is_empty());
    }

    #[test]
    fn vanilla_pack_uses_fast_greedy_path_for_cube_all_blocks() {
        let Some(pack_path) =
            std::env::var_os("NUCLEATION_TEST_RESOURCE_PACK").filter(|v| !v.is_empty())
        else {
            return;
        };
        let pack_path = std::path::PathBuf::from(pack_path);
        let bytes = std::fs::read(&pack_path).unwrap_or_else(|e| {
            panic!(
                "failed to read NUCLEATION_TEST_RESOURCE_PACK ({}): {e}",
                pack_path.display()
            )
        });
        let pack = ResourcePackSource::from_bytes_with_builtin_fallback(&bytes).unwrap();
        let mut schem = UniversalSchematic::new("VanillaCube".to_string());
        schem.fill_cuboid_str((0, 0, 0), (31, 31, 31), "minecraft:stone");
        schem.fill_cuboid_str((0, 16, 0), (31, 31, 31), "minecraft:light_blue_concrete");

        let mut stream = schem
            .stream_compact_chunks(&pack, &MeshConfig::default(), 1)
            .unwrap();
        let atlas = stream.take_atlas().unwrap();
        assert!(atlas.width >= 16 && !atlas.regions.is_empty());
        assert!(
            stream.tile_rects().len() >= 2,
            "expected stone + light_blue_concrete tiles, got {}",
            stream.tile_rects().len()
        );
        let chunks: Vec<_> = stream.map(|r| r.unwrap()).collect();
        assert_eq!(chunks.len(), 1);
        let verts = chunks[0].total_vertices();
        let tris = chunks[0].total_triangles();
        // Fast greedy path emits 4 verts per 2 tris (verts == 2 * tris), and compresses 32x32 faces heavily!
        assert_eq!(verts, tris * 2, "must use fast greedy quads, not complex fallback");
        assert!(tris <= 64, "expected greedy compression on 32^3 box, got {tris} tris");
    }

    fn count_stream_layer_tris(
        schem: &UniversalSchematic,
        pack: &ResourcePackSource,
    ) -> (usize, usize, usize) {
        let mut stream = schem
            .stream_compact_chunks(pack, &MeshConfig::default(), 1)
            .unwrap();
        let _ = stream.take_atlas().unwrap();
        let (mut op, mut cut, mut tr) = (0usize, 0usize, 0usize);
        for chunk in stream {
            let c = chunk.unwrap();
            op += c.opaque.iter().map(|b| b.indices.len() / 3).sum::<usize>();
            cut += c.cutout.iter().map(|b| b.indices.len() / 3).sum::<usize>();
            tr += c.transparent.iter().map(|b| b.indices.len() / 3).sum::<usize>();
        }
        (op, cut, tr)
    }

    fn test_transparent_pack() -> ResourcePackSource {
        let mut pack = ResourcePackSource::builtin_procedural();
        let add_translucent = |pack: &mut ResourcePackSource, name: &str, rgba: [u8; 4]| {
            let block = format!("minecraft:{name}");
            let tex = format!("minecraft:block/{name}");
            let bs = format!(r#"{{"variants":{{"":{{"model":"{tex}"}}}}}}"#);
            let model = format!(
                r##"{{"textures":{{"all":"{tex}"}},"elements":[{{"from":[0,0,0],"to":[16,16,16],"faces":{{"down":{{"texture":"#all","cullface":"down"}},"up":{{"texture":"#all","cullface":"up"}},"north":{{"texture":"#all","cullface":"north"}},"south":{{"texture":"#all","cullface":"south"}},"west":{{"texture":"#all","cullface":"west"}},"east":{{"texture":"#all","cullface":"east"}}}}}}]}}"##
            );
            let mut pixels = Vec::with_capacity(16 * 16 * 4);
            for _ in 0..(16 * 16) {
                pixels.extend_from_slice(&rgba);
            }
            pack.add_blockstate_json(&block, &bs).unwrap();
            pack.add_model_json(&tex, &model).unwrap();
            pack.add_texture(&tex, 16, 16, pixels).unwrap();
        };
        add_translucent(&mut pack, "glass", [220, 240, 255, 110]);
        add_translucent(&mut pack, "white_stained_glass", [255, 255, 255, 140]);
        add_translucent(&mut pack, "red_stained_glass", [220, 60, 60, 140]);
        add_translucent(&mut pack, "ice", [160, 200, 255, 160]);
        pack
    }

    #[test]
    fn transparent_solids_cull_inner_faces_across_16_and_32_chunk_borders() {
        let pack = test_transparent_pack();

        // 1. Solid glass sphere (radius 10 -> spans 16³ sub-chunk borders)
        let mut glass_sphere = UniversalSchematic::new("GlassSphere".to_string());
        for y in -10..=10 {
            for z in -10..=10 {
                for x in -10..=10 {
                    if x * x + y * y + z * z <= 100 {
                        let _ = glass_sphere.set_block_from_string(x + 10, y + 10, z + 10, "minecraft:glass");
                    }
                }
            }
        }
        let ref_mesh = glass_sphere.to_mesh(&pack, &MeshConfig::default()).unwrap();
        let ref_tr = ref_mesh.transparent.indices.len() / 3;
        assert!(ref_tr > 1000, "reference glass sphere must have outer shell tris");
        let (op, cut, tr) = count_stream_layer_tris(&glass_sphere, &pack);
        assert_eq!(op, 0);
        assert_eq!(cut, 0);
        assert_eq!(
            tr, ref_tr,
            "glass sphere must emit zero inner faces (stream={tr} vs ref={ref_tr})"
        );

        // 2. Solid 36x20x36 glass box spanning both 16³ and 32³ chunk borders
        let mut glass_box = UniversalSchematic::new("GlassBox".to_string());
        glass_box.fill_cuboid_str((0, 0, 0), (35, 19, 35), "minecraft:glass");
        let (op, cut, tr) = count_stream_layer_tris(&glass_box, &pack);
        let expected_outer_tris = 2 * (36 * 36 * 2 + 36 * 20 * 4);
        assert_eq!(op, 0);
        assert_eq!(cut, 0);
        assert_eq!(
            tr, expected_outer_tris,
            "36x20x36 glass box must emit only outer shell ({expected_outer_tris} tris), got {tr}"
        );
    }

    #[test]
    fn water_and_mixed_transparent_vs_opaque_culling_matches_reference_across_chunk_borders() {
        let pack = test_transparent_pack();

        // 1. Solid water pool crossing 16 and 32 borders, with an opaque roof over part of it
        let mut water = UniversalSchematic::new("WaterPool".to_string());
        water.fill_cuboid_str((0, 0, 0), (33, 4, 33), "minecraft:water");
        water.fill_cuboid_str((14, 5, 14), (19, 5, 19), "minecraft:stone");
        let ref_water = water.to_mesh(&pack, &MeshConfig::default()).unwrap();
        let (_, _, stream_water_tr) = count_stream_layer_tris(&water, &pack);
        let ref_water_tr = ref_water.transparent.indices.len() / 3;
        assert!(ref_water_tr > 2000, "water pool must produce visible outer surface");
        assert_eq!(
            stream_water_tr, ref_water_tr,
            "water pool transparent tris must match reference (stream={stream_water_tr} vs ref={ref_water_tr})"
        );

        // 2. Mixed transparent kinds side by side + against opaque across 16 and 32 borders
        let mut mixed = UniversalSchematic::new("MixedTransparent".to_string());
        // Clear glass touching white_stained_glass (different groups -> face KEPT)
        // white_stained_glass touching red_stained_glass (same stained_glass group -> face CULLED)
        // glass touching water (different groups -> face KEPT)
        // glass & water touching stone (opaque culls transparent face, stone emits face into transparent)
        mixed.fill_cuboid_str((12, 0, 12), (19, 7, 19), "minecraft:glass");
        mixed.fill_cuboid_str((20, 0, 12), (27, 7, 19), "minecraft:white_stained_glass");
        mixed.fill_cuboid_str((28, 0, 12), (35, 7, 19), "minecraft:red_stained_glass");
        mixed.fill_cuboid_str((12, 0, 20), (19, 7, 27), "minecraft:water");
        mixed.fill_cuboid_str((12, 0, 28), (19, 7, 35), "minecraft:ice");
        mixed.fill_cuboid_str((20, 0, 20), (35, 7, 35), "minecraft:stone");

        let ref_mixed = mixed.to_mesh(&pack, &MeshConfig::default()).unwrap();
        let (_, stream_cut, stream_tr) = count_stream_layer_tris(&mixed, &pack);
        let ref_cut = ref_mixed.cutout.indices.len() / 3;
        let ref_tr = ref_mixed.transparent.indices.len() / 3;
        assert!(ref_tr > 500, "mixed transparent scene must produce transparent tris");
        assert_eq!(
            stream_cut, ref_cut,
            "mixed transparent cutout tris must match reference (stream={stream_cut} vs ref={ref_cut})"
        );
        assert_eq!(
            stream_tr, ref_tr,
            "mixed transparent tris must match reference (stream={stream_tr} vs ref={ref_tr})"
        );
    }

    #[test]
    fn overhanging_block_models_keep_faces_extending_into_neighbor_air_cells() {
        let mut pack = ResourcePackSource::builtin_procedural();
        let block = "minecraft:test_overhang";
        let tex = "minecraft:block/test_overhang";
        let bs = format!(r#"{{"variants":{{"":{{"model":"{tex}"}}}}}}"#);
        // Two elements: a core cube inside [0..16] plus a wide arm extending into
        // the neighboring +X air cell [16..28] and +Y air cell [16..26], so its
        // face centroids land in adjacent air cells (both mid-chunk and across
        // 16³ sub-chunk boundaries).
        let model = format!(
            r##"{{"textures":{{"all":"{tex}"}},"elements":[{{"from":[2,0,2],"to":[14,14,14],"faces":{{"down":{{"texture":"#all"}},"up":{{"texture":"#all"}},"north":{{"texture":"#all"}},"south":{{"texture":"#all"}},"west":{{"texture":"#all"}},"east":{{"texture":"#all"}}}}}},{{"from":[16,4,4],"to":[28,26,12],"faces":{{"down":{{"texture":"#all"}},"up":{{"texture":"#all"}},"north":{{"texture":"#all"}},"south":{{"texture":"#all"}},"west":{{"texture":"#all"}},"east":{{"texture":"#all"}}}}}}]}}"##
        );
        let pixels = [200u8, 120, 40, 255].repeat(16 * 16);
        pack.add_blockstate_json(block, &bs).unwrap();
        pack.add_model_json(tex, &model).unwrap();
        pack.add_texture(tex, 16, 16, pixels).unwrap();

        // 1. Mid-chunk overhang into adjacent interior air cell (x=5 -> x=6)
        let mut mid = UniversalSchematic::new("MidOverhang".to_string());
        let _ = mid.set_block_from_string(5, 5, 5, block);
        let ref_mid = mid.to_mesh(&pack, &MeshConfig::default()).unwrap();
        let (stream_op, stream_cut, stream_tr) = count_stream_layer_tris(&mid, &pack);
        assert_eq!(stream_cut, 0);
        assert_eq!(stream_tr, 0);
        assert_eq!(
            stream_op,
            ref_mid.opaque.indices.len() / 3,
            "mid-chunk overhanging faces must not be dropped"
        );
        assert_eq!(stream_op, 24, "2 boxes * 6 faces * 2 tris = 24 tris");

        // 2. Border overhang across a 16³ sub-chunk boundary (x=15 -> x=16 air)
        //    with both an empty neighbor sub-chunk and a populated neighbor sub-chunk
        let mut border_empty = UniversalSchematic::new("BorderOverhangEmpty".to_string());
        let _ = border_empty.set_block_from_string(15, 15, 5, block);
        let ref_be = border_empty.to_mesh(&pack, &MeshConfig::default()).unwrap();
        let (be_op, _, _) = count_stream_layer_tris(&border_empty, &pack);
        assert_eq!(
            be_op,
            ref_be.opaque.indices.len() / 3,
            "16-border overhanging faces into empty neighbor must not be dropped"
        );

        let mut border_pop = UniversalSchematic::new("BorderOverhangPopulated".to_string());
        let _ = border_pop.set_block_from_string(15, 5, 5, block);
        // Place another complex block in the adjacent sub-chunk next to the air cell
        // so the adjacent sub-chunk also runs `mesh_subchunk_16_complex` — must not duplicate!
        let _ = border_pop.set_block_from_string(16, 5, 6, block);
        let ref_bp = border_pop.to_mesh(&pack, &MeshConfig::default()).unwrap();
        let (bp_op, _, _) = count_stream_layer_tris(&border_pop, &pack);
        assert_eq!(
            bp_op,
            ref_bp.opaque.indices.len() / 3,
            "16-border overhanging faces next to populated complex sub-chunk must emit exactly once (stream={bp_op} vs ref={})",
            ref_bp.opaque.indices.len() / 3
        );
    }

    #[test]
    fn complex_subchunk_with_dynamic_particle_textures_keeps_shared_atlas_uvs() {
        let mut pack = ResourcePackSource::builtin_procedural();

        // Register a lit campfire model + 16x16 big_smoke particle frames so
        // `schematic-mesher` synthesizes the `_particle/big_smoke` dynamic
        // texture (which sorts ahead of `minecraft:block/stone_bricks` in
        // `AtlasBuilder` and previously shifted stone_bricks UVs into empty
        // transparent padding in the uploaded atlas).
        let campfire_bs = r#"{"variants":{"facing=north,lit=true":{"model":"minecraft:block/campfire"},"facing=north,lit=false":{"model":"minecraft:block/campfire"}}}"#;
        let campfire_model = r##"{"textures":{"log":"block/campfire_log","lit_log":"minecraft:block/campfire_log_lit","fire":"minecraft:block/campfire_fire"},"elements":[{"from":[0,0,0],"to":[16,7,16],"faces":{"down":{"texture":"#log"},"up":{"texture":"#lit_log"},"north":{"texture":"#log"},"south":{"texture":"#log"},"west":{"texture":"#log"},"east":{"texture":"#log"}}},{"from":[2,4,8],"to":[14,16,8],"faces":{"north":{"texture":"#fire"},"south":{"texture":"#fire"}}}]}"##;
        pack.add_blockstate_json("minecraft:campfire", campfire_bs)
            .unwrap();
        pack.add_model_json("minecraft:block/campfire", campfire_model)
            .unwrap();
        pack.add_texture(
            "minecraft:block/campfire_log",
            16,
            16,
            [120, 80, 40, 255].repeat(16 * 16),
        )
        .unwrap();
        pack.add_texture(
            "minecraft:block/campfire_log_lit",
            16,
            16,
            [220, 100, 20, 255].repeat(16 * 16),
        )
        .unwrap();
        pack.add_texture(
            "minecraft:block/campfire_fire",
            16,
            16,
            [255, 160, 20, 255].repeat(16 * 16),
        )
        .unwrap();
        for i in 0..12 {
            pack.add_texture(
                &format!("minecraft:particle/big_smoke_{i}"),
                16,
                16,
                [200, 200, 200, 255].repeat(16 * 16),
            )
            .unwrap();
        }
        pack.add_texture(
            "minecraft:particle/flame",
            8,
            8,
            [255, 180, 40, 255].repeat(8 * 8),
        )
        .unwrap();

        for top_block in ["minecraft:campfire", "minecraft:torch"] {
            let mut s = UniversalSchematic::new("Pillar".to_string());
            s.fill_cuboid_str((-1, 0, -1), (1, 0, 1), "minecraft:polished_andesite");
            s.fill_cuboid_str((0, 1, 0), (0, 9, 0), "minecraft:stone_bricks");
            s.fill_cuboid_str((-1, 10, -1), (1, 10, 1), "minecraft:chiseled_stone_bricks");
            let _ = s.set_block_from_string(0, 11, 0, top_block);

            let mut stream = stream_compact_chunks(&s, &pack, &MeshConfig::default(), 1).unwrap();
            let atlas = stream.take_atlas().expect("shared atlas");
            if top_block == "minecraft:campfire" {
                assert!(
                    atlas.contains("_particle/big_smoke"),
                    "shared atlas must include dynamic _particle/big_smoke tile"
                );
            } else {
                assert!(
                    atlas.contains("_particle/flame"),
                    "shared atlas must include dynamic _particle/flame tile"
                );
            }

            let mut opaque_verts = 0usize;
            let mut zero_alpha_verts = 0usize;
            for chunk in stream {
                let chunk = chunk.unwrap();
                for batch in &chunk.opaque {
                    for v in &batch.vertices {
                        if v.tile_id == 0 {
                            opaque_verts += 1;
                            let u = (v.uv[0] as f32 / 65535.0).clamp(0.0, 0.9999);
                            let tv = (v.uv[1] as f32 / 65535.0).clamp(0.0, 0.9999);
                            let px = (u * atlas.width as f32) as usize;
                            let py = (tv * atlas.height as f32) as usize;
                            let alpha = atlas.pixels[(py * atlas.width as usize + px) * 4 + 3];
                            if alpha == 0 {
                                zero_alpha_verts += 1;
                            }
                        }
                    }
                }
            }
            assert!(opaque_verts > 0, "{top_block}: expected opaque vertices");
            assert_eq!(
                zero_alpha_verts, 0,
                "{top_block}: all opaque vertices must sample valid atlas pixels (zero transparent padding hits)"
            );
        }
    }
}
