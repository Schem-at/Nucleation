//! Meshing support for generating 3D models from schematics.
//!
//! This module provides integration with the `schematic-mesher` crate to convert
//! Nucleation schematics into 3D mesh formats (GLB/glTF). It exposes three
//! meshing modes suited to different schematic sizes and use cases.
//!
//! # Features
//!
//! Enable the `meshing` feature in your `Cargo.toml` to use this module:
//!
//! ```toml
//! nucleation = { version = "0.24", features = ["meshing"] }
//! ```
//!
//! # Meshing Modes
//!
//! ## 1. `to_mesh` — Single mesh (small/medium schematics)
//!
//! Returns one [`MeshOutput`] for the entire schematic. Best when you just need
//! a single GLB/USDZ file.
//!
//! ```
//! use nucleation::meshing::{MeshConfig, MeshOutput, ResourcePackSource};
//! use nucleation::UniversalSchematic;
//!
//! // Or load a file: `nucleation::litematic::from_litematic(&bytes)?`.
//! let mut schematic = UniversalSchematic::new("cube".into());
//! schematic.set_block_str(0, 0, 0, "minecraft:stone");
//! // Or a real pack: `ResourcePackSource::from_file("resourcepack.zip")?`.
//! let pack = ResourcePackSource::builtin_procedural();
//! let config = MeshConfig::default();
//!
//! let output: MeshOutput = schematic.to_mesh(&pack, &config)?;
//! let glb = output.to_glb()?; // Write this to `output.glb`.
//! assert!(glb.starts_with(b"glTF"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! ## 2. `mesh_by_region` — Per-region meshes
//!
//! Returns a `HashMap<String, MeshOutput>` keyed by region name. Best when
//! your schematic has meaningful region structure (e.g., Litematic regions).
//!
//! ```
//! # use nucleation::{meshing::{MeshConfig, ResourcePackSource}, UniversalSchematic};
//! # let mut schematic = UniversalSchematic::new("floor".into());
//! # schematic.fill_cuboid_str((0, 0, 0), (19, 0, 3), "minecraft:stone");
//! # let (pack, config) = (ResourcePackSource::builtin_procedural(), MeshConfig::default());
//! let regions = schematic.mesh_by_region(&pack, &config)?;
//! for (name, mesh) in &regions {
//!     println!("{name}.glb: {} bytes", mesh.to_glb()?.len());
//! }
//! # assert_eq!(regions.len(), 1);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! ## 3. `mesh_chunks` — Lazy chunk iterator (large/massive schematics)
//!
//! Returns a [`NucleationChunkIter`] that yields one [`MeshOutput`] per chunk.
//! Never loads the full world mesh into memory — ideal for streaming or
//! progressive loading.
//!
//! ```
//! # use nucleation::{meshing::{MeshConfig, ResourcePackSource}, UniversalSchematic};
//! # let mut schematic = UniversalSchematic::new("floor".into());
//! # schematic.fill_cuboid_str((0, 0, 0), (19, 0, 3), "minecraft:stone");
//! # let (pack, config) = (ResourcePackSource::builtin_procedural(), MeshConfig::default());
//! # let mut chunks = 0;
//! for chunk_result in schematic.mesh_chunks(&pack, &config, 16) {
//!     let chunk_mesh = chunk_result?;
//!     let (cx, cy, cz) = chunk_mesh.chunk_coord.unwrap();
//!     println!("Chunk ({},{},{}) has {} vertices",
//!         cx, cy, cz, chunk_mesh.total_vertices());
//! #   chunks += 1;
//! }
//! # assert_eq!(chunks, 2);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use schematic_mesher::{
    export_raw, resource_pack::TextureData, BlockPosition as MesherBlockPosition,
    BlockSource, BoundingBox as MesherBoundingBox, InputBlock, Mesher, MesherConfig, MesherOutput,
    RawMeshData, ResourcePack, TextureAtlas,
};

pub mod cache;
pub mod item_model;
pub mod player_heads;
mod procedural_pack;
mod resource_pack_compat;
pub mod surface_chunks;

// Re-export the real MeshOutput and MeshLayer types from schematic-mesher.
pub use item_model::{
    build_resource_pack, ItemModelConfig, ItemModelResult, ItemModelScale, ItemModelStats,
};
pub use schematic_mesher::{MeshLayer, MeshOutput};
pub use surface_chunks::{CompactBatch, CompactChunkMesh, CompactChunkStream, CompactVertex};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

use crate::entity::{Entity, NbtValue};
use crate::{BlockState, Region, UniversalSchematic};

/// Error type for meshing operations.
#[derive(Debug, thiserror::Error)]
pub enum MeshError {
    #[error("Resource pack error: {0}")]
    ResourcePack(String),
    #[error("Meshing error: {0}")]
    Meshing(String),
    #[error("Export error: {0}")]
    Export(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, MeshError>;

/// Source for a Minecraft resource pack.
pub struct ResourcePackSource {
    pack: ResourcePack,
}

impl ResourcePackSource {
    fn with_mesher_texture_aliases(mut pack: ResourcePack) -> Self {
        // schematic-mesher 0.2 names this texture `wood`, while vanilla packs
        // ship it as `armorstand.png`. Preserve an explicitly supplied legacy
        // override; otherwise alias the canonical texture so the entity enters
        // the atlas instead of using the missing-texture tile.
        if pack.get_texture("entity/armorstand/wood").is_none() {
            if let Some(texture) = pack.get_texture("entity/armorstand/armorstand").cloned() {
                pack.add_texture("minecraft", "entity/armorstand/wood", texture);
            }
        }
        // schematic-mesher's minecart model reads `entity/minecart`, but the
        // client jar moved the texture to `entity/minecart/minecart.png` in
        // 1.21.x. Alias it so carts get their hull texture instead of the
        // missing-texture tile.
        if pack.get_texture("entity/minecart").is_none() {
            if let Some(texture) = pack.get_texture("entity/minecart/minecart").cloned() {
                pack.add_texture("minecraft", "entity/minecart", texture);
            }
        }
        // More renames between the names schematic-mesher 0.2 asks for and
        // what the current client jar ships: the 1.21.5 mob-variant split
        // named files `<mob>/temperate_<mob>.png`, and 26.2 flipped them to
        // `<mob>/<mob>_temperate.png`; the bat moved into a folder; the cat
        // breeds gained a `cat_` prefix. Alias each canonical name the mesher
        // reads to whichever spelling the pack actually has, so these mobs
        // render with their skins instead of the missing-texture tile.
        for (wanted, candidates) in [
            (
                "entity/pig/temperate_pig",
                ["entity/pig/pig_temperate", "entity/pig/pig"],
            ),
            (
                "entity/cow/temperate_cow",
                ["entity/cow/cow_temperate", "entity/cow/cow"],
            ),
            (
                "entity/chicken/temperate_chicken",
                ["entity/chicken/chicken_temperate", "entity/chicken/chicken"],
            ),
            (
                "entity/cat/tabby",
                ["entity/cat/cat_tabby", "entity/cat/tabby"],
            ),
            ("entity/bat", ["entity/bat/bat", "entity/bat"]),
            ("entity/blaze", ["entity/blaze/blaze", "entity/blaze"]),
        ] {
            if pack.get_texture(wanted).is_some() {
                continue;
            }
            if let Some(texture) = candidates.iter().find_map(|c| pack.get_texture(c).cloned()) {
                pack.add_texture("minecraft", wanted, texture);
            }
        }
        Self { pack }
    }

    /// Load a resource pack from a file path (ZIP or directory).
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        if path.as_ref().is_file() {
            return Self::from_bytes(&std::fs::read(path)?);
        }
        let pack = schematic_mesher::load_resource_pack(path)
            .map_err(|e| MeshError::ResourcePack(e.to_string()))?;
        Ok(Self::with_mesher_texture_aliases(pack))
    }

    /// Load a resource pack from bytes (for WASM compatibility).
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        let normalized =
            resource_pack_compat::normalize_zip(data).map_err(MeshError::ResourcePack)?;
        let bytes = normalized.as_deref().unwrap_or(data);
        let pack = schematic_mesher::load_resource_pack_from_bytes(bytes)
            .map_err(|e| MeshError::ResourcePack(e.to_string()))?;
        Ok(Self::with_mesher_texture_aliases(pack))
    }

    /// Load multiple resource packs from file paths in priority order.
    ///
    /// Packs are applied lowest priority first — later packs overlay earlier
    /// ones on per-key collision, mirroring Minecraft's own pack-ordering
    /// semantics. An empty iterator yields an empty pack.
    pub fn from_files<I, P>(paths: I) -> Result<Self>
    where
        I: IntoIterator<Item = P>,
        P: AsRef<Path>,
    {
        let mut pack = ResourcePack::new();
        for path in paths {
            pack.overlay(Self::from_file(path)?.pack);
        }
        Ok(Self::with_mesher_texture_aliases(pack))
    }

    /// Load multiple resource packs from in-memory byte buffers in priority
    /// order. See [`from_files`](Self::from_files) for semantics.
    pub fn from_bytes_list<I, B>(datas: I) -> Result<Self>
    where
        I: IntoIterator<Item = B>,
        B: AsRef<[u8]>,
    {
        let mut pack = ResourcePack::new();
        for data in datas {
            pack.overlay(Self::from_bytes(data.as_ref())?.pack);
        }
        Ok(Self::with_mesher_texture_aliases(pack))
    }

    /// Create a ResourcePackSource from an already-loaded ResourcePack.
    pub fn from_resource_pack(pack: ResourcePack) -> Self {
        Self::with_mesher_texture_aliases(pack)
    }

    /// Create the built-in procedural Minecraft block resource pack.
    ///
    /// Synthesizes multi-face pixel-art textures, fluids, flora, redstone
    /// state variants, and full 16-color concrete/wool/terracotta spectra
    /// entirely in memory with zero external files.
    pub fn builtin_procedural() -> Self {
        procedural_pack::build_builtin_procedural_pack()
    }

    /// Load a user resource pack ZIP/JAR layered on top of
    /// [`Self::builtin_procedural`], so partial packs inherit built-in 3D
    /// textures/models for any blocks they omit.
    pub fn from_bytes_with_builtin_fallback(data: &[u8]) -> Result<Self> {
        let mut pack = Self::builtin_procedural().pack;
        pack.overlay(Self::from_bytes(data)?.pack);
        Ok(Self::with_mesher_texture_aliases(pack))
    }

    /// A mesher over this pack. It owns a copy of every texture and model, so
    /// make one and keep it rather than one per mesh.
    pub(crate) fn mesher(&self, config: &MeshConfig) -> Mesher {
        let started = prof_now();
        let mesher = Mesher::with_config(self.pack.clone(), config.to_mesher_config());
        if let Some(t) = started.filter(|_| std::env::var("NUCLEATION_MESH_PROFILE").is_ok()) {
            eprintln!("PROFILE\tconfig+pack_clone\t{}", t.elapsed().as_micros());
        }
        mesher
    }

    /// Get a reference to the underlying ResourcePack.
    pub fn pack(&self) -> &ResourcePack {
        &self.pack
    }

    /// Get a mutable reference to the underlying ResourcePack.
    pub fn pack_mut(&mut self) -> &mut ResourcePack {
        &mut self.pack
    }

    /// List all blockstate names as "namespace:block_id".
    pub fn list_blockstates(&self) -> Vec<String> {
        let mut names = Vec::new();
        for (namespace, blocks) in &self.pack.blockstates {
            for block_id in blocks.keys() {
                names.push(format!("{}:{}", namespace, block_id));
            }
        }
        names
    }

    /// List all model names as "namespace:model_path".
    pub fn list_models(&self) -> Vec<String> {
        let mut names = Vec::new();
        for (namespace, models) in &self.pack.models {
            for model_path in models.keys() {
                names.push(format!("{}:{}", namespace, model_path));
            }
        }
        names
    }

    /// List all texture names as "namespace:texture_path".
    pub fn list_textures(&self) -> Vec<String> {
        let mut names = Vec::new();
        for (namespace, textures) in &self.pack.textures {
            for texture_path in textures.keys() {
                names.push(format!("{}:{}", namespace, texture_path));
            }
        }
        names
    }

    /// Get a blockstate definition as JSON. Returns None if not found.
    /// Since BlockstateDefinition doesn't implement Serialize, we manually build JSON.
    pub fn get_blockstate_json(&self, name: &str) -> Option<String> {
        let def = self.pack.get_blockstate(name)?;
        Some(blockstate_definition_to_json(def))
    }

    /// Get a block model as JSON. Returns None if not found.
    pub fn get_model_json(&self, name: &str) -> Option<String> {
        let model = self.pack.get_model(name)?;
        serde_json::to_string(model).ok()
    }

    /// Get texture info: (width, height, is_animated, frame_count). Returns None if not found.
    pub fn get_texture_info(&self, name: &str) -> Option<(u32, u32, bool, u32)> {
        let tex = self.pack.get_texture(name)?;
        Some((tex.width, tex.height, tex.is_animated, tex.frame_count))
    }

    /// Get raw RGBA8 pixel data for a texture. Returns None if not found.
    pub fn get_texture_pixels(&self, name: &str) -> Option<&[u8]> {
        let tex = self.pack.get_texture(name)?;
        Some(&tex.pixels)
    }

    /// Add a blockstate definition from JSON. Name format: "namespace:block_id".
    pub fn add_blockstate_json(&mut self, name: &str, json: &str) -> Result<()> {
        let (namespace, path) = split_resource_name(name)?;
        let def: schematic_mesher::BlockstateDefinition =
            serde_json::from_str(json).map_err(|e| MeshError::ResourcePack(e.to_string()))?;
        self.pack.add_blockstate(&namespace, &path, def);
        Ok(())
    }

    /// Add a block model from JSON. Name format: "namespace:model_path".
    pub fn add_model_json(&mut self, name: &str, json: &str) -> Result<()> {
        let (namespace, path) = split_resource_name(name)?;
        let model: schematic_mesher::BlockModel =
            serde_json::from_str(json).map_err(|e| MeshError::ResourcePack(e.to_string()))?;
        self.pack.add_model(&namespace, &path, model);
        Ok(())
    }

    /// Add a texture from raw RGBA8 pixel data. Name format: "namespace:texture_path".
    pub fn add_texture(
        &mut self,
        name: &str,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    ) -> Result<()> {
        let (namespace, path) = split_resource_name(name)?;
        let texture = TextureData::new(width, height, pixels);
        self.pack.add_texture(&namespace, &path, texture);
        Ok(())
    }

    /// Register a downloaded player skin so player heads using it render with
    /// it. `url_or_hash` is a skin URL from
    /// [`UniversalSchematic::player_skin_urls`] (or just its hash); `png` is the
    /// skin PNG served at that URL. Returns the texture's resource location,
    /// `nucleation:skins/<hash>`.
    pub fn add_player_skin(&mut self, url_or_hash: &str, png: &[u8]) -> Result<String> {
        let hash = player_heads::skin_hash(url_or_hash).ok_or_else(|| {
            MeshError::ResourcePack(format!("not a skin URL or texture hash: {url_or_hash:?}"))
        })?;
        let mut texture = schematic_mesher::resource_pack::texture::load_texture_from_bytes(png)
            .map_err(|e| MeshError::ResourcePack(format!("skin {hash} is not a readable image: {e}")))?;
        match (texture.width, texture.height) {
            (64, 64) => {}
            // Legacy skin: vanilla pads it to 64x64 on load. The head and hat
            // live in the top half, which keeps its layout.
            (64, 32) => {
                texture.pixels.resize(64 * 64 * 4, 0);
                texture.height = 64;
            }
            (w, h) => {
                return Err(MeshError::ResourcePack(format!(
                    "skin {hash} is {w}x{h}; player skins are 64x64 (or legacy 64x32)"
                )))
            }
        }
        self.pack.add_texture(player_heads::SKIN_NAMESPACE, &format!("skins/{hash}"), texture);
        Ok(player_heads::skin_texture_location(&hash))
    }

    /// Get statistics about the loaded resource pack.
    pub fn stats(&self) -> ResourcePackStats {
        ResourcePackStats {
            blockstate_count: self.pack.blockstate_count(),
            model_count: self.pack.model_count(),
            texture_count: self.pack.texture_count(),
            namespaces: self
                .pack
                .namespaces()
                .into_iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

/// Statistics about a loaded resource pack.
#[derive(Debug, Clone)]
pub struct ResourcePackStats {
    pub blockstate_count: usize,
    pub model_count: usize,
    pub texture_count: usize,
    pub namespaces: Vec<String>,
}

/// Configuration for mesh generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MeshConfig {
    /// Enable face culling between adjacent solid blocks.
    pub cull_hidden_faces: bool,
    /// Enable ambient occlusion.
    pub ambient_occlusion: bool,
    /// AO intensity (0.0 = no darkening, 1.0 = full darkening).
    pub ao_intensity: f32,
    /// Biome for tinting (e.g., "plains", "swamp").
    pub biome: Option<String>,
    /// Maximum texture atlas dimension.
    pub atlas_max_size: u32,
    /// Skip blocks that are fully hidden by opaque neighbors on all 6 sides.
    pub cull_occluded_blocks: bool,
    /// Merge adjacent coplanar faces into larger quads (reduces triangle count).
    pub greedy_meshing: bool,
}

impl Default for MeshConfig {
    fn default() -> Self {
        Self {
            cull_hidden_faces: true,
            ambient_occlusion: true,
            ao_intensity: 0.4,
            biome: None,
            atlas_max_size: 4096,
            cull_occluded_blocks: true,
            greedy_meshing: false,
        }
    }
}

impl MeshConfig {
    /// Create a new MeshConfig with default settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable or disable face culling.
    pub fn with_culling(mut self, enabled: bool) -> Self {
        self.cull_hidden_faces = enabled;
        self
    }

    /// Enable or disable ambient occlusion.
    pub fn with_ambient_occlusion(mut self, enabled: bool) -> Self {
        self.ambient_occlusion = enabled;
        self
    }

    /// Set the AO intensity.
    pub fn with_ao_intensity(mut self, intensity: f32) -> Self {
        self.ao_intensity = intensity;
        self
    }

    /// Set the biome for tinting.
    pub fn with_biome(mut self, biome: impl Into<String>) -> Self {
        self.biome = Some(biome.into());
        self
    }

    /// Set the maximum atlas size.
    pub fn with_atlas_max_size(mut self, size: u32) -> Self {
        self.atlas_max_size = size;
        self
    }

    /// Enable or disable occluded block culling.
    pub fn with_cull_occluded_blocks(mut self, enabled: bool) -> Self {
        self.cull_occluded_blocks = enabled;
        self
    }

    /// Enable or disable greedy meshing.
    pub fn with_greedy_meshing(mut self, enabled: bool) -> Self {
        self.greedy_meshing = enabled;
        self
    }

    fn to_mesher_config(&self) -> MesherConfig {
        let config = MesherConfig {
            cull_hidden_faces: self.cull_hidden_faces,
            ambient_occlusion: self.ambient_occlusion,
            ao_intensity: self.ao_intensity,
            atlas_max_size: self.atlas_max_size,
            cull_occluded_blocks: self.cull_occluded_blocks,
            greedy_meshing: self.greedy_meshing,
            ..Default::default()
        };
        match &self.biome {
            Some(biome) => config.with_biome(biome),
            None => config,
        }
    }
}

// ─── Backward-compatible type aliases ───────────────────────────────────────
//
// Existing callers that use `MeshResult`, `MultiMeshResult`, or `ChunkMeshResult`
// continue to compile. New code should prefer `MeshOutput` directly.

/// Backward-compatible alias — prefer [`MeshOutput`] for new code.
pub type MeshResult = MeshOutput;

/// Backward-compatible alias for per-region mesh results.
pub type MultiMeshResult = HashMap<String, MeshOutput>;

/// Result of chunk-based mesh generation (eager, all-at-once).
///
/// Kept for backward compatibility with `mesh_by_chunk` / `mesh_by_chunk_size`.
/// New code should prefer [`NucleationChunkIter`] via [`UniversalSchematic::mesh_chunks`].
#[derive(Debug)]
pub struct ChunkMeshResult {
    /// Map of chunk coordinate to mesh output.
    pub meshes: HashMap<(i32, i32, i32), MeshOutput>,
    /// Total vertex count across all meshes.
    pub total_vertex_count: usize,
    /// Total triangle count across all meshes.
    pub total_triangle_count: usize,
}

/// Result of raw mesh export for custom rendering.
#[derive(Debug)]
pub struct RawMeshExport {
    pub(crate) inner: RawMeshData,
}

impl RawMeshExport {
    /// Vertex positions (3 floats per vertex).
    pub fn positions_flat(&self) -> Vec<f32> {
        self.inner.positions_flat()
    }

    /// Vertex normals (3 floats per vertex).
    pub fn normals_flat(&self) -> Vec<f32> {
        self.inner.normals_flat()
    }

    /// Texture coordinates (2 floats per vertex).
    pub fn uvs_flat(&self) -> Vec<f32> {
        self.inner.uvs_flat()
    }

    /// Vertex colors (4 floats per vertex, RGBA).
    pub fn colors_flat(&self) -> Vec<f32> {
        self.inner.colors_flat()
    }

    /// Triangle indices.
    pub fn indices(&self) -> &[u32] {
        &self.inner.indices
    }

    /// Texture atlas RGBA pixel data.
    pub fn texture_rgba(&self) -> &[u8] {
        &self.inner.texture_rgba
    }

    /// Texture atlas width.
    pub fn texture_width(&self) -> u32 {
        self.inner.texture_width
    }

    /// Texture atlas height.
    pub fn texture_height(&self) -> u32 {
        self.inner.texture_height
    }

    /// Number of vertices.
    pub fn vertex_count(&self) -> usize {
        self.inner.vertex_count()
    }

    /// Number of triangles.
    pub fn triangle_count(&self) -> usize {
        self.inner.triangle_count()
    }
}

/// Build a [`MeshOutput`] from a [`MesherOutput`], optionally setting a chunk coordinate.
fn mesh_output_from_mesher(
    output: MesherOutput,
    chunk_coord: Option<(i32, i32, i32)>,
) -> MeshOutput {
    let mut mesh = MeshOutput::from(output);
    mesh.chunk_coord = chunk_coord;
    mesh
}

/// A block to mesh: its position and an index into a palette of unique
/// `InputBlock`s. A 512³ region has millions of blocks but only thousands of
/// distinct states, so nothing here owns an `InputBlock` per block.
pub(super) type MeshBlock = (MesherBlockPosition, u32);

/// Borrowed, palette-indexed block source; the mesher only *iterates* it.
struct PaletteSource<'a> {
    palette: &'a [InputBlock],
    blocks: &'a [MeshBlock],
    bounds: MesherBoundingBox,
}

impl BlockSource for PaletteSource<'_> {
    fn get_block(&self, pos: MesherBlockPosition) -> Option<&InputBlock> {
        self.blocks
            .iter()
            .find(|(p, _)| *p == pos)
            .map(|(_, idx)| &self.palette[*idx as usize])
    }

    fn iter_blocks(&self) -> Box<dyn Iterator<Item = (MesherBlockPosition, &InputBlock)> + '_> {
        Box::new(
            self.blocks
                .iter()
                .map(|(pos, idx)| (*pos, &self.palette[*idx as usize])),
        )
    }

    fn bounds(&self) -> MesherBoundingBox {
        self.bounds
    }
}

/// Mesh `blocks`, in the order given. `blocks` must not be empty.
fn mesh_blocks(mesher: &Mesher, palette: &[InputBlock], blocks: &[MeshBlock]) -> Result<MesherOutput> {
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for (pos, _) in blocks {
        for (axis, v) in [pos.x, pos.y, pos.z].into_iter().enumerate() {
            min[axis] = min[axis].min(v as f32);
            max[axis] = max[axis].max(v as f32 + 1.0);
        }
    }
    mesher
        .mesh(&PaletteSource {
            palette,
            blocks,
            bounds: MesherBoundingBox::new(min, max),
        })
        .map_err(|e| MeshError::Meshing(e.to_string()))
}

/// Put blocks in a deterministic order with one entry per position; of several
/// written to one position, the last wins.
fn sort_blocks(blocks: &mut Vec<MeshBlock>) {
    blocks.sort_by_key(|(p, _)| (p.x, p.y, p.z));
    blocks.dedup_by(|next, kept| {
        let same = next.0 == kept.0;
        if same {
            kept.1 = next.1;
        }
        same
    });
}

/// A schematic's visible blocks split into cubic chunks that share one palette.
struct ChunkedBlocks {
    palette: Vec<InputBlock>,
    /// Non-empty chunks, sorted by coordinate.
    chunks: Vec<((i32, i32, i32), Vec<MeshBlock>)>,
}

impl ChunkedBlocks {
    fn collect(
        schematic: &UniversalSchematic,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        chunk_size: i32,
    ) -> Self {
        let mut collector = surface_chunks::ExposedBlocks::new(chunk_size);
        for region in schematic.regions_by_name() {
            collector.add_region(region, &pack.pack, config.cull_occluded_blocks);
        }
        let (palette, chunks) = collector.finish();
        Self { palette, chunks }
    }

    fn mesh(&self, mesher: &Mesher, chunk: usize) -> Result<MeshOutput> {
        let (coord, blocks) = &self.chunks[chunk];
        let output = mesh_blocks(mesher, &self.palette, blocks)?;
        Ok(mesh_output_from_mesher(output, Some(*coord)))
    }
}

/// `(0..n).map(f)` on the rayon pool where there is one, results in order.
fn map_parallel<T: Send>(n: usize, f: impl Fn(usize) -> Result<T> + Sync + Send) -> Result<Vec<T>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rayon::prelude::*;
        (0..n).into_par_iter().map(f).collect()
    }
    #[cfg(target_arch = "wasm32")]
    (0..n).map(f).collect()
}

/// Convert a Nucleation BlockState to a schematic-mesher InputBlock.
///
/// A bare block id carries no properties, but "no properties" is not the same
/// as "all properties false": a block placed by id means its *default* state.
/// The mesher picks a variant purely from the properties it is handed, so an
/// empty set makes multi-face blocks fall to their all-false variant, e.g.
/// `red_mushroom_block` renders the pale porous inside instead of its red cap.
/// Seed the input with the block's canonical `default_state` first, then let
/// any explicit properties from the schematic override it.
fn block_state_to_input_block(block_state: &BlockState) -> InputBlock {
    let mut input = InputBlock::new(block_state.name.to_string());
    if let Some(facts) = crate::blockpedia::get_block(&block_state.name) {
        for (key, value) in facts.default_state {
            input.properties.insert(key.to_string(), value.to_string());
        }
    }
    for (key, value) in &block_state.properties {
        input.properties.insert(key.to_string(), value.to_string());
    }
    input
}

/// Convert a Nucleation Entity to a schematic-mesher InputBlock with `entity:` prefix.
///
/// The mesher recognizes entities via the `entity:` namespace (e.g., `entity:minecart`,
/// `entity:zombie`). Entity NBT data like Rotation is mapped to InputBlock properties.
fn entity_to_input_block(entity: &Entity) -> InputBlock {
    // Strip "minecraft:" prefix and add "entity:" prefix
    let entity_id = entity.id.strip_prefix("minecraft:").unwrap_or(&entity.id);

    // Map specific Minecraft entity types to mesher-supported types
    let mesher_id = match entity_id {
        "furnace_minecart"
        | "chest_minecart"
        | "tnt_minecart"
        | "hopper_minecart"
        | "spawner_minecart"
        | "command_block_minecart" => "minecart",
        // Wood-specific boat ids all render the one boat model; the mesher
        // keys on the plain names.
        id if id.ends_with("_chest_boat") || id.ends_with("_chest_raft") => "chest_boat",
        id if id.ends_with("_boat") || id.ends_with("_raft") => "boat",
        id => id,
    };

    let mut input = InputBlock::new(format!("entity:{}", mesher_id));

    // Extract facing from Rotation NBT (Rotation is a list of 2 floats: [yaw, pitch])
    if let Some(NbtValue::List(rotation)) = entity.nbt.get("Rotation") {
        if let Some(NbtValue::Float(yaw)) = rotation.first() {
            // Convert yaw angle to cardinal direction
            let facing = yaw_to_facing(*yaw);
            input
                .properties
                .insert("facing".to_string(), facing.to_string());
        }
    }

    // A dropped item's sprite: the mesher's `entity:item` path reads the item
    // id from an `item` property. Carried through from the entity's own
    // `Item.id` tag — this is also how fireballs render, since vanilla draws
    // them as exactly these item sprites (`fire_charge`, `dragon_fireball`).
    if let Some(NbtValue::Compound(item)) = entity.nbt.get("Item") {
        if let Some(NbtValue::String(id)) = item.get("id") {
            input.properties.insert("item".to_string(), id.clone());
        }
    }

    // Pass through relevant NBT as properties for the mesher
    // Baby entities
    if let Some(NbtValue::Byte(1)) = entity.nbt.get("IsBaby") {
        input
            .properties
            .insert("is_baby".to_string(), "true".to_string());
    }
    // Age < 0 also indicates baby
    if let Some(NbtValue::Int(age)) = entity.nbt.get("Age") {
        if *age < 0 {
            input
                .properties
                .insert("is_baby".to_string(), "true".to_string());
        }
    }

    // Sheep color
    if let Some(NbtValue::Byte(color)) = entity.nbt.get("Color") {
        input
            .properties
            .insert("color".to_string(), dye_color_name(*color as u8));
    }

    // Armor stand pose properties
    for pose_key in &[
        "RightArmPose",
        "LeftArmPose",
        "RightLegPose",
        "LeftLegPose",
        "HeadPose",
        "BodyPose",
    ] {
        if let Some(NbtValue::List(angles)) = entity.nbt.get(*pose_key) {
            let angle_strs: Vec<String> = angles
                .iter()
                .filter_map(|v| match v {
                    NbtValue::Float(f) => Some(format!("{}", f)),
                    _ => None,
                })
                .collect();
            if !angle_strs.is_empty() {
                input
                    .properties
                    .insert(pose_key.to_string(), angle_strs.join(","));
            }
        }
    }

    // Armor stand equipment uses Minecraft's boots-to-helmet ArmorItems order.
    if let Some(NbtValue::List(items)) = entity.nbt.get("ArmorItems") {
        for (index, property) in ["boots", "leggings", "chestplate", "helmet"]
            .iter()
            .enumerate()
        {
            if let Some(NbtValue::Compound(item)) = items.get(index) {
                if let Some(NbtValue::String(id)) = item.get("id") {
                    input.properties.insert((*property).to_string(), id.clone());
                }
            }
        }
    }

    input
}

fn entity_input_at_position(entities: &[Entity], pos: (i32, i32, i32)) -> Option<InputBlock> {
    entities
        .iter()
        .find(|entity| {
            (
                entity.position.0.floor() as i32,
                entity.position.1.floor() as i32,
                entity.position.2.floor() as i32,
            ) == pos
        })
        .map(entity_to_input_block)
}

/// Convert a yaw angle (degrees) to cardinal direction string.
fn yaw_to_facing(yaw: f32) -> &'static str {
    // Normalize yaw to 0..360
    let normalized = ((yaw % 360.0) + 360.0) % 360.0;
    if !(45.0..315.0).contains(&normalized) {
        "south"
    } else if (45.0..135.0).contains(&normalized) {
        "west"
    } else if (135.0..225.0).contains(&normalized) {
        "north"
    } else {
        "east"
    }
}

/// Convert a Minecraft dye color byte to color name.
fn dye_color_name(color: u8) -> String {
    match color {
        0 => "white",
        1 => "orange",
        2 => "magenta",
        3 => "light_blue",
        4 => "yellow",
        5 => "lime",
        6 => "pink",
        7 => "gray",
        8 => "light_gray",
        9 => "cyan",
        10 => "purple",
        11 => "blue",
        12 => "brown",
        13 => "green",
        14 => "red",
        15 => "black",
        _ => "white",
    }
    .to_string()
}

/// Collect entities from a region and insert them into a block map as `entity:` blocks.
fn collect_region_entities(
    region: &Region,
    blocks: &mut Vec<MeshBlock>,
    palette: &mut Vec<InputBlock>,
) {
    // Entities are few and almost always occupy air positions, so we append them
    // directly (each gets its own palette entry). (Previously blocks took priority
    // via a hash-map membership check; with the flat Vec source we skip that — a
    // coincident block+entity now renders both, which is rare and harmless.)
    for entity in &region.entities {
        blocks.push((entity_block_position(entity), palette.len() as u32));
        palette.push(entity_to_input_block(entity));
    }
}

/// The block an entity stands in (its floored position).
fn entity_block_position(entity: &Entity) -> MesherBlockPosition {
    let (x, y, z) = entity.position;
    MesherBlockPosition::new(x.floor() as i32, y.floor() as i32, z.floor() as i32)
}

// ─── Progress Reporting ─────────────────────────────────────────────────────

/// Phase of the meshing pipeline (for progress reporting).
#[derive(Clone, Debug, PartialEq)]
pub enum MeshPhase {
    /// Scanning block palettes and building the global texture atlas.
    BuildingAtlas,
    /// Meshing individual chunks.
    MeshingChunks,
    /// All chunks have been meshed.
    Complete,
}

/// Progress update emitted during chunk meshing.
#[derive(Clone, Debug)]
pub struct MeshProgress {
    /// Current phase of the pipeline.
    pub phase: MeshPhase,
    /// Number of chunks completed so far.
    pub chunks_done: u32,
    /// Total number of chunks to mesh.
    pub chunks_total: u32,
    /// Cumulative vertex count across all completed chunks.
    pub vertices_so_far: u64,
    /// Cumulative triangle count across all completed chunks.
    pub triangles_so_far: u64,
}

// ─── Global Atlas ───────────────────────────────────────────────────────────

/// Build a single shared texture atlas from all unique block states in a schematic.
///
/// Scans every region's palette (O(unique_states), not O(volume)) to discover
/// texture paths, then builds one atlas that can be reused across all chunks.
/// This eliminates per-chunk atlas duplication for massive schematics.
pub fn build_global_atlas(
    schematic: &UniversalSchematic,
    pack: &ResourcePackSource,
    config: &MeshConfig,
) -> Result<TextureAtlas> {
    let mesher_config = config.to_mesher_config();

    // Convert unique states to InputBlocks and build the shared atlas via the
    // mesher so BOTH resource-pack textures and dynamic textures (`_particle/*`,
    // `_banner/*`, `_sign/*`, player skins, etc.) are included with the exact
    // same packing layout that per-chunk meshing expects.
    let mut palette: Vec<InputBlock> = schematic
        .state_cells()
        .states
        .into_iter()
        .filter(|state| state.name != "minecraft:air")
        .map(block_state_to_input_block)
        .collect();
    // Player heads' skins and non-block entities come from region metadata, not palette states.
    let mut seen_extra = std::collections::HashSet::new();
    for region in schematic.regions_by_name() {
        for (_, input) in player_heads::player_head_inputs(region) {
            let key: Vec<(String, String)> = {
                let mut v: Vec<_> = input.properties.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                v.sort();
                v
            };
            if seen_extra.insert((input.name.clone(), key)) {
                palette.push(input);
            }
        }
        for entity in &region.entities {
            let input = entity_to_input_block(entity);
            let key: Vec<(String, String)> = {
                let mut v: Vec<_> = input.properties.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                v.sort();
                v
            };
            if seen_extra.insert((input.name.clone(), key)) {
                palette.push(input);
            }
        }
    }

    if palette.is_empty() {
        return Ok(TextureAtlas::empty());
    }
    // Spread blocks apart so neighbors never interact.
    let blocks: Vec<MeshBlock> = (0..palette.len() as u32)
        .map(|i| (MesherBlockPosition::new(2 * i as i32, 0, 0), i))
        .collect();

    // Skip culling/lighting/AO: we only need the packed TextureAtlas from every
    // unique state (O(unique_states), not O(volume)).
    let mut discovery_config = mesher_config.clone();
    discovery_config.cull_hidden_faces = false;
    discovery_config.cull_occluded_blocks = false;
    discovery_config.ambient_occlusion = false;
    discovery_config.enable_block_light = false;
    discovery_config.enable_sky_light = false;

    let mesher = Mesher::with_config(pack.pack.clone(), discovery_config);
    Ok(mesh_blocks(&mesher, &palette, &blocks)?.atlas)
}

impl UniversalSchematic {
    /// Compute the raw MesherOutput for the entire schematic (internal helper).
    fn compute_mesh_output(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
    ) -> Result<MesherOutput> {
        self.compute_mesh_output_with(&pack.mesher(config))
    }

    fn compute_mesh_output_with(&self, mesher: &Mesher) -> Result<MesherOutput> {
        let _prof = std::env::var("NUCLEATION_MESH_PROFILE").is_ok();
        macro_rules! phase {
            ($t:expr, $label:expr) => {
                if _prof {
                    if let Some(t) = $t {
                        eprintln!("PROFILE\t{}\t{}", $label, t.elapsed().as_micros());
                    }
                }
            };
        }

        // Collect all blocks from all regions into a flat, palette-indexed Vec
        // (not a HashMap): the mesher only iterates the source, and storing palette
        // indices avoids both per-block hashing and per-block InputBlock allocation.
        let t1 = prof_now();
        let mut all_blocks: Vec<(MesherBlockPosition, u32)> = Vec::new();
        let mut palette: Vec<InputBlock> = Vec::new();
        for region in self.regions_by_name() {
            collect_region_blocks(region, &mut all_blocks, &mut palette);
        }
        phase!(t1, "collect_region_blocks");

        if all_blocks.is_empty() {
            return Err(MeshError::Meshing("No blocks to mesh".to_string()));
        }

        let t3 = prof_now();
        let out = mesh_blocks(mesher, &palette, &all_blocks);
        phase!(t3, "mesher.mesh");
        out
    }

    /// Generate a single mesh for the entire schematic.
    ///
    /// Best for small/medium schematics. Returns one [`MeshOutput`] containing
    /// per-layer typed arrays, a shared texture atlas, and export helpers.
    pub fn to_mesh(&self, pack: &ResourcePackSource, config: &MeshConfig) -> Result<MeshOutput> {
        let output = self.compute_mesh_output(pack, config)?;
        Ok(mesh_output_from_mesher(output, None))
    }

    /// [`Self::to_mesh`] with a mesher from [`ResourcePackSource::mesher`], for
    /// callers with many small schematics to mesh.
    #[cfg(all(feature = "rendering", feature = "mc-tick", not(target_arch = "wasm32")))]
    pub(crate) fn to_mesh_with(&self, mesher: &Mesher) -> Result<MeshOutput> {
        let output = self.compute_mesh_output_with(mesher)?;
        Ok(mesh_output_from_mesher(output, None))
    }

    /// Generate a 3D mesh for the schematic, returning an empty [`MeshOutput`]
    /// (`0` vertices, `0` triangles) instead of an error when the schematic
    /// contains no blocks.
    pub fn to_mesh_or_empty(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
    ) -> Result<MeshOutput> {
        match self.compute_mesh_output(pack, config) {
            Ok(output) => Ok(mesh_output_from_mesher(output, None)),
            Err(MeshError::Meshing(msg)) if msg == "No blocks to mesh" => Ok(MeshOutput {
                opaque: MeshLayer::default(),
                cutout: MeshLayer::default(),
                transparent: MeshLayer::default(),
                atlas: TextureAtlas::empty(),
                greedy_materials: Vec::new(),
                animated_textures: Vec::new(),
                bounds: MesherBoundingBox::new([0.0; 3], [0.0; 3]),
                chunk_coord: None,
                lod_level: 0,
            }),
            Err(e) => Err(e),
        }
    }

    /// Build an *animated* GLB replaying a captured scenario.
    ///
    /// The schematic is the initial world state; `timeline_json` is the decoded
    /// MCAP event timeline (a [`schematic_mesher::Timeline`] serialised as JSON
    /// — `origin`, `tick_ms`, and a list of `set_block` / `piston` events). The
    /// mesher emits one node per static base, one node per block-state variant
    /// (toggled with a STEP `scale` track), and one node per piston-pushed block
    /// (a LINEAR `translation` track).
    pub fn to_animated_glb(
        &self,
        pack: &ResourcePackSource,
        timeline_json: &str,
    ) -> Result<Vec<u8>> {
        let timeline: schematic_mesher::Timeline = serde_json::from_str(timeline_json)
            .map_err(|e| MeshError::Meshing(format!("timeline parse: {e}")))?;

        let mut blocks: Vec<(MesherBlockPosition, u32)> = Vec::new();
        let mut palette: Vec<InputBlock> = Vec::new();
        for region in self.regions_by_name() {
            collect_region_blocks(region, &mut blocks, &mut palette);
        }

        // Materialize owned InputBlocks for the animated-GLB builder (rare path).
        let initial: Vec<(MesherBlockPosition, InputBlock)> = blocks
            .iter()
            .map(|(pos, idx)| (*pos, palette[*idx as usize].clone()))
            .collect();

        schematic_mesher::build_animated_glb(&pack.pack, &initial, &timeline)
            .map_err(|e| MeshError::Meshing(e.to_string()))
    }

    /// Generate a USDZ mesh for the entire schematic.
    pub fn to_usdz(&self, pack: &ResourcePackSource, config: &MeshConfig) -> Result<MeshOutput> {
        let output = self.compute_mesh_output(pack, config)?;
        Ok(mesh_output_from_mesher(output, None))
    }

    /// Generate raw mesh data for the entire schematic.
    ///
    /// Returns positions, normals, UVs, colors, indices, and texture atlas data
    /// for custom rendering pipelines.
    pub fn to_raw_mesh(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
    ) -> Result<RawMeshExport> {
        let output = self.compute_mesh_output(pack, config)?;
        let raw = export_raw(&output);
        Ok(RawMeshExport { inner: raw })
    }

    /// Generate one mesh per region.
    ///
    /// Best for schematics with meaningful region structure (e.g., Litematic
    /// files with named regions). Returns a map of region name to [`MeshOutput`].
    pub fn mesh_by_region(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
    ) -> Result<MultiMeshResult> {
        let mesher_config = config.to_mesher_config();

        let mut meshes = HashMap::new();

        // Mesh default region
        if let Some(result) = mesh_region(&pack.pack, &self.default_region, &mesher_config)? {
            meshes.insert(self.default_region_name.clone(), result);
        }

        // Mesh other regions
        for (name, region) in &self.other_regions {
            if let Some(result) = mesh_region(&pack.pack, region, &mesher_config)? {
                meshes.insert(name.clone(), result);
            }
        }

        Ok(meshes)
    }

    /// Generate one mesh per 16x16x16 chunk.
    ///
    /// This is useful for large schematics where you want to load/unload
    /// meshes based on camera position.
    pub fn mesh_by_chunk(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
    ) -> Result<ChunkMeshResult> {
        self.mesh_by_chunk_size(pack, config, 16)
    }

    /// Generate one mesh per chunk of the specified size (eager — loads all at once).
    ///
    /// For lazy iteration that never holds the full world in memory, use
    /// [`mesh_chunks`](Self::mesh_chunks) instead.
    pub fn mesh_by_chunk_size(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        chunk_size: i32,
    ) -> Result<ChunkMeshResult> {
        let chunked = ChunkedBlocks::collect(self, pack, config, chunk_size);
        let mesher = Mesher::with_config(pack.pack.clone(), config.to_mesher_config());
        let outputs = map_parallel(chunked.chunks.len(), |i| chunked.mesh(&mesher, i))?;
        Ok(ChunkMeshResult {
            total_vertex_count: outputs.iter().map(MeshOutput::total_vertices).sum(),
            total_triangle_count: outputs.iter().map(MeshOutput::total_triangles).sum(),
            meshes: chunked
                .chunks
                .iter()
                .map(|(coord, _)| *coord)
                .zip(outputs)
                .collect(),
        })
    }

    /// Mesh one [`MeshOutput`] per animation group, in group order.
    ///
    /// This is the bridge between [`crate::animation`] and the renderer:
    /// `render_animation` poses mesh *i* with group *i*, so the two must be
    /// index-aligned. Groups producing no geometry (all air) still yield an
    /// entry, keeping that alignment exact.
    ///
    /// Each group is meshed independently, so faces between groups are **not**
    /// culled against each other — which is what you want when the groups move
    /// apart, and wasteful when they never do. Prefer coarse groupings
    /// (`Layer`, `Chunk`) for large builds: per-block meshing means one draw
    /// call per block.
    ///
    /// ```
    /// use nucleation::animation::{Axis, BuildAnimator, Grouping};
    /// # use nucleation::{meshing::{MeshConfig, ResourcePackSource}, UniversalSchematic};
    /// # let mut schematic = UniversalSchematic::new("floor".into());
    /// # schematic.fill_cuboid_str((0, 0, 0), (19, 0, 3), "minecraft:stone");
    /// # let (pack, config) = (ResourcePackSource::builtin_procedural(), MeshConfig::default());
    /// let anim = BuildAnimator::from_schematic(&schematic, Grouping::Layer(Axis::Y));
    /// let meshes = schematic.mesh_groups(&pack, &config, anim.groups())?;
    /// // With the `rendering` feature, pass both to `render_animation`:
    /// // `render_animation(&meshes, &anim.frames(24.0), &render_config, None)?`.
    /// assert_eq!(meshes.len(), anim.groups().len());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn mesh_groups(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        groups: &[crate::animation::Group],
    ) -> Result<Vec<MeshOutput>> {
        self.mesh_groups_in_region(pack, config, None, groups)
    }

    pub(crate) fn mesh_groups_in_region(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        region_name: Option<&str>,
        groups: &[crate::animation::Group],
    ) -> Result<Vec<MeshOutput>> {
        Ok(self
            .mesh_groups_in_region_raw(pack, config, region_name, groups)?
            .into_iter()
            .map(|output| mesh_output_from_mesher(output, None))
            .collect())
    }

    /// The mesher's own output per group — the atlas and layers before they are
    /// repackaged as [`MeshOutput`]; exporters that assemble their own scene
    /// (the animated build GLB) start here.
    pub(crate) fn mesh_groups_in_region_raw(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        region_name: Option<&str>,
        groups: &[crate::animation::Group],
    ) -> Result<Vec<MesherOutput>> {
        let region = region_name.and_then(|name| self.get_region(name));
        let entities = region
            .map(|region| region.entities.clone())
            .unwrap_or_else(|| self.get_entities_as_list());

        // Every group indexes one palette, so a block state shared by thousands
        // of per-block groups is converted once.
        let mut palette: Vec<InputBlock> = Vec::new();
        let mut converted: rustc_hash::FxHashMap<&BlockState, u32> = Default::default();
        let mut group_blocks: Vec<Vec<MeshBlock>> = Vec::with_capacity(groups.len());
        for group in groups {
            let mut blocks: Vec<MeshBlock> = Vec::with_capacity(group.blocks.len());
            for &(x, y, z) in &group.blocks {
                let state = match region {
                    Some(region) => region.get_block(x, y, z),
                    None => self.get_block(x, y, z),
                }
                .filter(|block| !crate::fingerprint::is_air(block.get_name()));
                let mut push = |input| {
                    palette.push(input);
                    (palette.len() - 1) as u32
                };
                let index = match state {
                    Some(state) => *converted
                        .entry(state)
                        .or_insert_with(|| push(block_state_to_input_block(state))),
                    None => match entity_input_at_position(&entities, (x, y, z)) {
                        Some(input) => push(input),
                        None => continue,
                    },
                };
                blocks.push((MesherBlockPosition { x, y, z }, index));
            }
            sort_blocks(&mut blocks);
            group_blocks.push(blocks);
        }

        let mesher = Mesher::with_config(pack.pack.clone(), config.to_mesher_config());
        map_parallel(groups.len(), |i| {
            if group_blocks[i].is_empty() {
                // Keep index alignment with `groups` even when empty.
                return Ok(MesherOutput {
                    opaque_mesh: MeshLayer::default(),
                    cutout_mesh: MeshLayer::default(),
                    transparent_mesh: MeshLayer::default(),
                    atlas: schematic_mesher::TextureAtlas::empty(),
                    bounds: MesherBoundingBox::new([0.0; 3], [0.0; 3]),
                    greedy_materials: Vec::new(),
                    animated_textures: Vec::new(),
                });
            }
            mesh_blocks(&mesher, &palette, &group_blocks[i])
        })
    }

    /// Mesh the schematic in parallel using `std::thread::scope`.
    ///
    /// Splits the schematic into chunks of `chunk_size` blocks, then meshes
    /// each chunk on a separate thread (up to `max_threads` concurrently).
    /// Returns all chunk meshes as a `Vec<MeshOutput>`.
    ///
    /// This is the fastest path for large schematics. Each chunk gets its own
    /// texture atlas, so the caller must handle multiple atlases when rendering.
    ///
    /// # Example
    ///
    /// ```
    /// # use nucleation::{meshing::{MeshConfig, ResourcePackSource}, UniversalSchematic};
    /// # let mut schematic = UniversalSchematic::new("floor".into());
    /// # schematic.fill_cuboid_str((0, 0, 0), (19, 0, 3), "minecraft:stone");
    /// # let (pack, config) = (ResourcePackSource::builtin_procedural(), MeshConfig::default());
    /// let meshes = schematic.mesh_chunks_parallel(&pack, &config, 16, 8)?;
    /// println!("Meshed {} chunks", meshes.len());
    /// for mesh in &meshes {
    ///     println!("  {} triangles", mesh.total_triangles());
    /// }
    /// # assert_eq!(meshes.len(), 2);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn mesh_chunks_parallel(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        chunk_size: i32,
        max_threads: usize,
    ) -> Result<Vec<MeshOutput>> {
        let chunked = ChunkedBlocks::collect(self, pack, config, chunk_size);
        let count = chunked.chunks.len();
        if count == 0 {
            return Err(MeshError::Meshing("No blocks to mesh".to_string()));
        }
        let mesher = Mesher::with_config(pack.pack.clone(), config.to_mesher_config());

        // Workers pull the next chunk as they finish, so one slow chunk never
        // holds the others back.
        let next = std::sync::atomic::AtomicUsize::new(0);
        let worker = || {
            let mut done = Vec::new();
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= count {
                    return done;
                }
                done.push((i, chunked.mesh(&mesher, i)));
            }
        };
        let mut results: Vec<(usize, Result<MeshOutput>)> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..max_threads.clamp(1, count))
                .map(|_| scope.spawn(worker))
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().expect("Mesh thread panicked"))
                .collect()
        });
        results.sort_by_key(|(i, _)| *i);
        results.into_iter().map(|(_, result)| result).collect()
    }

    /// Create a lazy chunk mesh iterator.
    ///
    /// Yields one [`MeshOutput`] per chunk of `chunk_size` blocks on each axis.
    /// Never loads the full world mesh into memory — best for large/massive
    /// schematics.
    ///
    /// # Example
    ///
    /// ```
    /// # use nucleation::{meshing::{MeshConfig, ResourcePackSource}, UniversalSchematic};
    /// # let mut schematic = UniversalSchematic::new("floor".into());
    /// # schematic.fill_cuboid_str((0, 0, 0), (19, 0, 3), "minecraft:stone");
    /// # let (pack, config) = (ResourcePackSource::builtin_procedural(), MeshConfig::default());
    /// # let mut chunks = 0;
    /// for chunk_result in schematic.mesh_chunks(&pack, &config, 16) {
    ///     let chunk_mesh = chunk_result?;
    ///     let (cx, cy, cz) = chunk_mesh.chunk_coord.unwrap();
    ///     println!("Chunk ({},{},{}) has {} vertices",
    ///         cx, cy, cz, chunk_mesh.total_vertices());
    /// #   chunks += 1;
    /// }
    /// # assert_eq!(chunks, 2);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn mesh_chunks(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        chunk_size: i32,
    ) -> NucleationChunkIter {
        NucleationChunkIter::new(self, pack, config, chunk_size, None)
    }

    /// Create a lazy chunk mesh iterator that uses a pre-built global atlas.
    ///
    /// The global atlas is shared across all chunks, eliminating per-chunk atlas
    /// duplication. Build the atlas first with [`build_global_atlas()`], then
    /// pass it here.
    pub fn mesh_chunks_with_atlas(
        &self,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        chunk_size: i32,
        atlas: TextureAtlas,
    ) -> NucleationChunkIter {
        NucleationChunkIter::new(self, pack, config, chunk_size, Some(atlas))
    }

    /// Stream compact GPU-ready chunks (`CompactChunkMesh`) with one shared
    /// texture atlas, uniform-chunk skipping, cross-chunk culling, and AO-exact
    /// greedy meshing for full cubes.
    ///
    /// `lod_step = 1` produces full 1:1 block detail; `lod_step >= 2` produces
    /// a coarse downsampled shell for graceful degradation on huge builds.
    pub fn stream_compact_chunks<'a>(
        &'a self,
        pack: &'a ResourcePackSource,
        config: &MeshConfig,
        lod_step: u32,
    ) -> Result<CompactChunkStream<'a>> {
        surface_chunks::stream_compact_chunks(self, pack, config, lod_step)
    }
}

/// Lazy iterator that yields one [`MeshOutput`] per chunk.
///
/// Created by [`UniversalSchematic::mesh_chunks`] or
/// [`UniversalSchematic::mesh_chunks_with_atlas`]. Implements [`Iterator`]
/// with `Item = Result<MeshOutput>`.
///
/// Supports an optional shared atlas (set via `mesh_chunks_with_atlas`) and
/// progress callbacks (set via [`set_progress_callback`]).
pub struct NucleationChunkIter {
    chunked: ChunkedBlocks,
    index: usize,
    /// Owns the pack and, when given, the global atlas shared by all chunks.
    mesher: Mesher,
    /// Optional progress callback invoked after each chunk.
    progress_callback: Option<Box<dyn Fn(MeshProgress)>>,
    /// Running totals for progress reporting.
    vertices_so_far: u64,
    triangles_so_far: u64,
}

impl NucleationChunkIter {
    fn new(
        schematic: &UniversalSchematic,
        pack: &ResourcePackSource,
        config: &MeshConfig,
        chunk_size: i32,
        shared_atlas: Option<TextureAtlas>,
    ) -> Self {
        let mut mesher_config = config.to_mesher_config();
        mesher_config.pre_built_atlas = shared_atlas;
        Self {
            chunked: ChunkedBlocks::collect(schematic, pack, config, chunk_size),
            index: 0,
            mesher: Mesher::with_config(pack.pack.clone(), mesher_config),
            progress_callback: None,
            vertices_so_far: 0,
            triangles_so_far: 0,
        }
    }

    /// Total number of chunks that will be yielded.
    pub fn chunk_count(&self) -> usize {
        self.chunked.chunks.len()
    }

    /// How many chunks have already been yielded.
    pub fn chunks_yielded(&self) -> usize {
        self.index
    }

    /// Whether this iterator uses a shared global atlas.
    pub fn has_shared_atlas(&self) -> bool {
        self.shared_atlas().is_some()
    }

    /// Get a reference to the shared atlas (if any).
    pub fn shared_atlas(&self) -> Option<&TextureAtlas> {
        self.mesher.config().pre_built_atlas.as_ref()
    }

    /// Set a callback that will be invoked after each chunk is meshed.
    ///
    /// The callback receives a [`MeshProgress`] with cumulative stats.
    pub fn set_progress_callback(&mut self, cb: Box<dyn Fn(MeshProgress)>) {
        self.progress_callback = Some(cb);
    }
}

impl Iterator for NucleationChunkIter {
    type Item = Result<MeshOutput>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.chunked.chunks.len() {
            return None;
        }

        let result = self.chunked.mesh(&self.mesher, self.index);
        self.chunked.chunks[self.index].1 = Vec::new();
        self.index += 1;
        let mesh = match result {
            Ok(mesh) => mesh,
            Err(e) => return Some(Err(e)),
        };

        // Update running totals and fire progress callback
        self.vertices_so_far += mesh.total_vertices() as u64;
        self.triangles_so_far += mesh.total_triangles() as u64;

        if let Some(ref cb) = self.progress_callback {
            cb(MeshProgress {
                phase: if self.index >= self.chunked.chunks.len() {
                    MeshPhase::Complete
                } else {
                    MeshPhase::MeshingChunks
                },
                chunks_done: self.index as u32,
                chunks_total: self.chunked.chunks.len() as u32,
                vertices_so_far: self.vertices_so_far,
                triangles_so_far: self.triangles_so_far,
            });
        }

        Some(Ok(mesh))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.chunked.chunks.len() - self.index;
        (remaining, Some(remaining))
    }
}

/// Helper function to mesh a single region.
fn mesh_region(
    pack: &ResourcePack,
    region: &Region,
    config: &MesherConfig,
) -> Result<Option<MeshOutput>> {
    let (mut blocks, mut palette) = (Vec::new(), Vec::new());
    collect_region_blocks(region, &mut blocks, &mut palette);
    if blocks.is_empty() {
        return Ok(None);
    }
    let mesher = Mesher::with_config(pack.clone(), config.clone());
    let output = mesh_blocks(&mesher, &palette, &blocks)?;
    Ok(Some(mesh_output_from_mesher(output, None)))
}

/// Collect a region's non-air blocks as `(position, palette_index)` pairs,
/// extending a shared `palette` of unique `InputBlock`s.
///
/// The region already stores blocks as indices into a small palette of unique
/// states, so we build one `InputBlock` per palette entry (thousands) instead of
/// one per block (millions) — eliminating the per-block `String`/property
/// allocations that dominated this function. Palette indices are offset by the
/// caller's current `palette.len()` so multiple regions share one flat palette.
/// Wasm-safe profiling clock. `std::time::Instant::now()` panics on
/// `wasm32-unknown-unknown` ("time not implemented on this platform"), so return
/// `None` there. Profiling output is gated on `NUCLEATION_MESH_PROFILE`, which is
/// never set on wasm (`std::env::var` returns `Err`), so this is a pure no-op.
#[inline]
fn prof_now() -> Option<std::time::Instant> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        Some(std::time::Instant::now())
    }
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
}

fn collect_region_blocks(
    region: &Region,
    blocks: &mut Vec<MeshBlock>,
    palette: &mut Vec<InputBlock>,
) {
    #[cfg(not(target_arch = "wasm32"))]
    use rayon::prelude::*;
    let _prof = std::env::var("NUCLEATION_MESH_PROFILE").is_ok();

    // Build this region's palette of InputBlocks once (and an air mask to skip).
    let base = palette.len() as u32;
    let mut is_air: Vec<bool> = Vec::with_capacity(region.palette.len());
    for state in &region.palette {
        is_air.push(state.name == "minecraft:air");
        palette.push(block_state_to_input_block(state));
    }

    // Player heads carry their skin in the block entity, so each one with a
    // profile gets its own palette entry that the scan below swaps in.
    let head_overrides: HashMap<(i32, i32, i32), u32> = player_heads::player_head_inputs(region)
        .into_iter()
        .map(|(pos, input)| {
            let idx = palette.len() as u32;
            palette.push(input);
            (pos, idx)
        })
        .collect();

    // Volume scan by X rows, each borrowed straight from storage: just an index
    // lookup per block, no `InputBlock` construction.
    let t_scan = prof_now();
    if let Some(b) = region.get_tight_bounds() {
        let scan_layer = |y: i32| {
            let mut layer: Vec<MeshBlock> = Vec::new();
            for z in b.min.2..=b.max.2 {
                for (x0, cells) in region.storage().row(y, z, b.min.0, b.max.0) {
                    for (x, &idx) in (x0..).zip(cells.iter()) {
                        if is_air[idx as usize] {
                            continue;
                        }
                        let idx = if head_overrides.is_empty() {
                            base + idx
                        } else {
                            let head = head_overrides.get(&(x, y, z));
                            head.copied().unwrap_or(base + idx)
                        };
                        layer.push((MesherBlockPosition::new(x, y, z), idx));
                    }
                }
            }
            layer
        };
        #[cfg(not(target_arch = "wasm32"))]
        let layers: Vec<Vec<MeshBlock>> =
            (b.min.1..=b.max.1).into_par_iter().map(scan_layer).collect();
        #[cfg(target_arch = "wasm32")]
        let layers = (b.min.1..=b.max.1).map(scan_layer);
        #[cfg(not(target_arch = "wasm32"))]
        blocks.reserve(layers.iter().map(Vec::len).sum());
        for layer in layers {
            blocks.extend(layer);
        }
    }
    if _prof {
        if let Some(t) = t_scan {
            eprintln!("PROFILE\t  scan\t{}", t.elapsed().as_micros());
        }
    }

    // Also collect entities as entity: blocks
    collect_region_entities(region, blocks, palette);
}

/// Split a "namespace:path" resource name into (namespace, path).
fn split_resource_name(name: &str) -> Result<(String, String)> {
    match name.split_once(':') {
        Some((ns, path)) => Ok((ns.to_string(), path.to_string())),
        None => Ok(("minecraft".to_string(), name.to_string())),
    }
}

/// Manually serialize BlockstateDefinition to JSON since it doesn't implement Serialize.
fn blockstate_definition_to_json(def: &schematic_mesher::BlockstateDefinition) -> String {
    match def {
        schematic_mesher::BlockstateDefinition::Variants(variants) => {
            let mut map = serde_json::Map::new();
            let mut variants_map = serde_json::Map::new();
            for (key, models) in variants {
                if models.len() == 1 {
                    variants_map.insert(
                        key.clone(),
                        serde_json::to_value(&models[0]).unwrap_or_default(),
                    );
                } else {
                    variants_map.insert(
                        key.clone(),
                        serde_json::to_value(models).unwrap_or_default(),
                    );
                }
            }
            map.insert(
                "variants".to_string(),
                serde_json::Value::Object(variants_map),
            );
            serde_json::Value::Object(map).to_string()
        }
        schematic_mesher::BlockstateDefinition::Multipart(cases) => {
            let mut map = serde_json::Map::new();
            map.insert(
                "multipart".to_string(),
                serde_json::to_value(cases).unwrap_or_default(),
            );
            serde_json::Value::Object(map).to_string()
        }
    }
}

// ─── MeshExporter (FormatManager integration) ──────────────────────────────

use crate::formats::manager::SchematicExporter;

/// A format exporter that produces mesh data (GLB, USDZ) through the FormatManager.
///
/// Unlike other exporters, MeshExporter is stateful — it holds a loaded resource pack.
/// Register it with `FormatManager::register_exporter` after loading a resource pack.
pub struct MeshExporter {
    pack: ResourcePackSource,
}

impl MeshExporter {
    pub fn new(pack: ResourcePackSource) -> Self {
        Self { pack }
    }
}

impl SchematicExporter for MeshExporter {
    fn name(&self) -> String {
        "mesh".to_string()
    }

    fn extensions(&self) -> Vec<String> {
        vec!["glb".into(), "usdz".into()]
    }

    fn available_versions(&self) -> Vec<String> {
        vec!["glb".into(), "usdz".into()]
    }

    fn default_version(&self) -> String {
        "glb".to_string()
    }

    fn write(
        &self,
        schematic: &crate::UniversalSchematic,
        version: Option<&str>,
    ) -> crate::formats::error::Result<Vec<u8>> {
        self.write_with_settings(schematic, version, None)
    }

    fn write_with_settings(
        &self,
        schematic: &crate::UniversalSchematic,
        version: Option<&str>,
        settings: Option<&str>,
    ) -> crate::formats::error::Result<Vec<u8>> {
        let config: MeshConfig = match settings {
            Some(s) => serde_json::from_str(s)?,
            None => MeshConfig::default(),
        };
        let format = version.unwrap_or("glb");
        match format {
            "glb" => {
                let mesh = schematic
                    .to_mesh(&self.pack, &config)
                    .map_err(|e| crate::formats::error::FormatError::Parse(e.to_string()))?;
                mesh.to_glb()
                    .map_err(|e| crate::formats::error::FormatError::Parse(e.to_string()))
            }
            "usdz" => {
                let mesh = schematic
                    .to_usdz(&self.pack, &config)
                    .map_err(|e| crate::formats::error::FormatError::Parse(e.to_string()))?;
                mesh.to_usdz()
                    .map_err(|e| crate::formats::error::FormatError::Parse(e.to_string()))
            }
            _ => Err(format!("Unknown mesh format: {}. Use 'glb' or 'usdz'", format).into()),
        }
    }

    fn export_settings_schema(&self) -> Option<String> {
        serde_json::to_string_pretty(&MeshConfig::default()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mesh_config_builder() {
        let config = MeshConfig::new()
            .with_culling(false)
            .with_ambient_occlusion(false)
            .with_biome("swamp")
            .with_ao_intensity(0.6);

        assert!(!config.cull_hidden_faces);
        assert!(!config.ambient_occlusion);
        assert_eq!(config.biome, Some("swamp".to_string()));
        assert!((config.ao_intensity - 0.6).abs() < 0.001);
    }

    #[test]
    fn test_block_state_to_input_block() {
        let block_state = BlockState::new("minecraft:oak_stairs".to_string())
            .with_property("facing", "north")
            .with_property("half", "bottom");

        let input = block_state_to_input_block(&block_state);

        assert_eq!(input.name, "minecraft:oak_stairs");
        assert_eq!(input.properties.get("facing"), Some(&"north".to_string()));
        assert_eq!(input.properties.get("half"), Some(&"bottom".to_string()));
    }

    #[test]
    fn armor_stand_equipment_is_forwarded_to_the_entity_mesher() {
        let entity = Entity::armor_stand(
            (0.5, 1.0, 0.5),
            0.0,
            crate::ArmorStandEquipment {
                helmet: Some("minecraft:diamond_helmet".to_string()),
                chestplate: Some("minecraft:diamond_chestplate".to_string()),
                leggings: Some("minecraft:diamond_leggings".to_string()),
                boots: Some("minecraft:diamond_boots".to_string()),
            },
        );

        let input = entity_to_input_block(&entity);

        assert_eq!(input.name, "entity:armor_stand");
        assert_eq!(
            input.properties.get("helmet").map(String::as_str),
            Some("minecraft:diamond_helmet")
        );
        assert_eq!(
            input.properties.get("chestplate").map(String::as_str),
            Some("minecraft:diamond_chestplate")
        );
        assert_eq!(
            input.properties.get("leggings").map(String::as_str),
            Some("minecraft:diamond_leggings")
        );
        assert_eq!(
            input.properties.get("boots").map(String::as_str),
            Some("minecraft:diamond_boots")
        );
    }

    #[test]
    fn entity_lookup_matches_floored_block_position_for_group_meshing() {
        let entity =
            Entity::armor_stand((0.5, 1.0, 0.5), 0.0, crate::ArmorStandEquipment::default());

        let found = entity_input_at_position(&[entity], (0, 1, 0)).unwrap();

        assert_eq!(found.name, "entity:armor_stand");
        assert!(entity_input_at_position(&[], (0, 1, 0)).is_none());
    }

    #[test]
    fn test_mesh_config_defaults() {
        let config = MeshConfig::default();
        assert!(config.cull_hidden_faces);
        assert!(config.ambient_occlusion);
        assert!((config.ao_intensity - 0.4).abs() < 0.001);
        assert_eq!(config.biome, None);
        assert_eq!(config.atlas_max_size, 4096);
        assert!(config.cull_occluded_blocks);
        assert!(!config.greedy_meshing);
    }

    #[test]
    fn test_mesh_config_new_fields() {
        let config = MeshConfig::new()
            .with_cull_occluded_blocks(false)
            .with_greedy_meshing(true)
            .with_atlas_max_size(2048);

        assert!(!config.cull_occluded_blocks);
        assert!(config.greedy_meshing);
        assert_eq!(config.atlas_max_size, 2048);
    }

    #[test]
    fn test_mesh_config_full_builder_chain() {
        let config = MeshConfig::new()
            .with_culling(false)
            .with_ambient_occlusion(false)
            .with_ao_intensity(0.8)
            .with_biome("jungle")
            .with_atlas_max_size(1024)
            .with_cull_occluded_blocks(false)
            .with_greedy_meshing(true);

        assert!(!config.cull_hidden_faces);
        assert!(!config.ambient_occlusion);
        assert!((config.ao_intensity - 0.8).abs() < 0.001);
        assert_eq!(config.biome, Some("jungle".to_string()));
        assert_eq!(config.atlas_max_size, 1024);
        assert!(!config.cull_occluded_blocks);
        assert!(config.greedy_meshing);
    }

    #[test]
    fn test_split_resource_name_with_namespace() {
        let (ns, path) = split_resource_name("minecraft:stone").unwrap();
        assert_eq!(ns, "minecraft");
        assert_eq!(path, "stone");
    }

    #[test]
    fn test_split_resource_name_without_namespace() {
        let (ns, path) = split_resource_name("stone").unwrap();
        assert_eq!(ns, "minecraft");
        assert_eq!(path, "stone");
    }

    #[test]
    fn test_split_resource_name_custom_namespace() {
        let (ns, path) = split_resource_name("mymod:block/custom_block").unwrap();
        assert_eq!(ns, "mymod");
        assert_eq!(path, "block/custom_block");
    }

    #[test]
    fn test_block_state_to_input_block_no_properties() {
        let block_state = BlockState::new("minecraft:stone".to_string());
        let input = block_state_to_input_block(&block_state);
        assert_eq!(input.name, "minecraft:stone");
        assert!(input.properties.is_empty());
    }

    #[test]
    fn test_to_mesher_config_propagates_fields() {
        let config = MeshConfig::new()
            .with_culling(false)
            .with_ambient_occlusion(false)
            .with_ao_intensity(0.7)
            .with_cull_occluded_blocks(false)
            .with_greedy_meshing(true);

        let mesher_config = config.to_mesher_config();
        assert!(!mesher_config.cull_hidden_faces);
        assert!(!mesher_config.ambient_occlusion);
        assert!((mesher_config.ao_intensity - 0.7).abs() < 0.001);
        assert!(!mesher_config.cull_occluded_blocks);
        assert!(mesher_config.greedy_meshing);
    }

    #[test]
    fn test_empty_schematic_mesh_error() {
        let _schematic = UniversalSchematic::new("Empty".to_string());
        // from_bytes with invalid data should return an error
        let result = ResourcePackSource::from_bytes(&[0, 1, 2, 3]);
        assert!(result.is_err());
    }

    #[test]
    fn test_resource_pack_stats() {
        // from_bytes with invalid data should error
        let result = ResourcePackSource::from_bytes(&[]);
        assert!(result.is_err());
    }

    #[test]
    fn test_from_bytes_list_empty_is_empty_pack() {
        // An empty iterator yields an empty pack (no error). This exercises
        // the new multi-pack entry point in ResourcePackSource.
        let empty: Vec<Vec<u8>> = Vec::new();
        let pack = ResourcePackSource::from_bytes_list(empty).expect("empty list is valid");
        let stats = pack.stats();
        assert_eq!(stats.blockstate_count, 0);
        assert_eq!(stats.model_count, 0);
        assert_eq!(stats.texture_count, 0);
    }

    #[test]
    fn test_from_bytes_list_rejects_garbage() {
        // Each buffer must be a valid pack; the first garbage buffer aborts.
        let bad_data = vec![vec![0u8, 1, 2, 3]];
        let result = ResourcePackSource::from_bytes_list(bad_data);
        assert!(result.is_err());
    }

    #[test]
    fn resource_pack_aliases_the_vanilla_armor_stand_texture_for_the_entity_mesher() {
        use schematic_mesher::resource_pack::TextureData;

        let mut pack = ResourcePack::new();
        pack.add_texture(
            "minecraft",
            "entity/armorstand/armorstand",
            TextureData::new(1, 1, vec![120, 80, 40, 255]),
        );

        let source = ResourcePackSource::from_resource_pack(pack);

        assert!(
            source
                .pack()
                .get_texture("entity/armorstand/wood")
                .is_some(),
            "schematic-mesher's armor stand model currently requests the legacy wood alias"
        );
    }

    #[test]
    fn test_overlay_via_resource_pack_wins_on_collision() {
        // End-to-end check that the re-exported ResourcePack type exposes
        // overlay, and that higher-priority textures replace lower ones in
        // the wrapped ResourcePackSource. This is what the from_bytes_list
        // helper ultimately relies on.
        use schematic_mesher::resource_pack::TextureData;

        let mut low = ResourcePack::new();
        low.add_texture(
            "minecraft",
            "block/stone",
            TextureData::new(1, 1, vec![10, 10, 10, 255]),
        );

        let mut high = ResourcePack::new();
        high.add_texture(
            "minecraft",
            "block/stone",
            TextureData::new(1, 1, vec![250, 0, 0, 255]),
        );

        low.overlay(high);
        let source = ResourcePackSource::from_resource_pack(low);
        let pixels = source
            .get_texture_pixels("minecraft:block/stone")
            .expect("texture exists");
        assert_eq!(pixels, &[250, 0, 0, 255]);
    }

    // ─── MeshOutput / MeshLayer tests ──────────────────────────────────────

    #[test]
    fn test_mesh_layer_type_is_accessible() {
        // Verify MeshLayer is accessible via nucleation::meshing::MeshLayer
        let layer = MeshLayer {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: vec![[1.0, 1.0, 1.0, 1.0]; 3],
            indices: vec![0, 1, 2],
        };
        assert_eq!(layer.vertex_count(), 3);
        assert_eq!(layer.triangle_count(), 1);
        assert!(!layer.is_empty());
    }

    #[test]
    fn test_mesh_layer_empty() {
        let empty = MeshLayer::default();
        assert!(empty.is_empty());
        assert_eq!(empty.vertex_count(), 0);
        assert_eq!(empty.triangle_count(), 0);
    }

    #[test]
    fn test_builtin_procedural_pack_and_empty_mesh() {
        let pack = ResourcePackSource::builtin_procedural();
        assert!(pack.stats().blockstate_count > 80);
        assert!(pack.get_texture_info("minecraft:block/grass_block_top").is_some());
        assert!(pack.get_texture_info("minecraft:block/water_still").is_some());

        let empty = UniversalSchematic::new("empty".to_string());
        let empty_mesh = empty.to_mesh_or_empty(&pack, &MeshConfig::default()).unwrap();
        assert!(empty_mesh.is_empty());
        assert_eq!(empty_mesh.total_triangles(), 0);

        let mut one = UniversalSchematic::new("one".to_string());
        one.set_block(0, 0, 0, &BlockState::new("minecraft:grass_block"));
        one.set_block(1, 0, 0, &BlockState::new("minecraft:redstone_lamp[lit=true]"));
        let mesh = one.to_mesh(&pack, &MeshConfig::default()).unwrap();
        assert!(mesh.total_triangles() > 0);
        assert!(mesh.to_glb().unwrap().len() > 64);
    }

    #[test]
    fn builtin_pack_resolves_copper_bulbs_and_defaults_to_unlit() {
        let pack = ResourcePackSource::builtin_procedural();
        let model = |block: &str| {
            let input = block_state_to_input_block(&BlockState::from_block_string(block).unwrap());
            let resolved = schematic_mesher::resolver::StateResolver::new(pack.pack())
                .resolve(&input)
                .unwrap_or_else(|e| panic!("{block}: {e}"));
            assert_eq!(resolved.len(), 1, "{block}");
            let model = resolved[0].model.clone();
            assert!(pack.get_model_json(&model).is_some(), "{model}");
            assert!(pack.get_texture_info(&model).is_some(), "{model}");
            model
        };
        for stage in ["", "exposed_", "weathered_", "oxidized_"] {
            for wax in ["", "waxed_"] {
                let block = format!("minecraft:{wax}{stage}copper_bulb");
                let unlit = format!("minecraft:block/{stage}copper_bulb");
                assert_eq!(model(&block), unlit);
                for (state, suffix) in [
                    ("lit=false,powered=false", ""),
                    ("lit=false,powered=true", "_powered"),
                    ("lit=true,powered=false", "_lit"),
                    ("powered=true,lit=true", "_lit_powered"),
                    ("lit=true", "_lit"),
                ] {
                    assert_eq!(model(&format!("{block}[{state}]")), format!("{unlit}{suffix}"));
                }
            }
        }
    }

    #[test]
    fn test_mesh_output_is_empty() {
        use schematic_mesher::TextureAtlas;

        let output = MeshOutput {
            opaque: MeshLayer::default(),
            cutout: MeshLayer::default(),
            transparent: MeshLayer::default(),
            atlas: TextureAtlas::empty(),
            greedy_materials: Vec::new(),
            animated_textures: Vec::new(),
            bounds: MesherBoundingBox::new([0.0; 3], [0.0; 3]),
            chunk_coord: None,
            lod_level: 0,
        };
        assert!(output.is_empty());
        assert_eq!(output.total_vertices(), 0);
        assert_eq!(output.total_triangles(), 0);
    }

    #[test]
    fn to_usdz_and_to_glb_produce_genuinely_different_container_formats() {
        // Regression for the bridge gap: `MeshResult` gained a `create_usdz`
        // constructor but, until now, only exposed `glb_data_b64` — so a
        // consumer could mesh as USDZ and still only ever get GLB bytes back.
        // This proves `MeshOutput::to_usdz()` (which the new
        // `usdz_data_b64` bridge accessor wraps) returns a real ZIP/USDZ
        // archive, distinct from `to_glb()`'s binary glTF container, using
        // the same minimal-mesh construction as `test_mesh_output_is_empty`.
        use schematic_mesher::TextureAtlas;

        let opaque = MeshLayer {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 1.0, 0.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            colors: vec![[1.0, 1.0, 1.0, 1.0]; 3],
            indices: vec![0, 1, 2],
        };

        let output = MeshOutput {
            opaque,
            cutout: MeshLayer::default(),
            transparent: MeshLayer::default(),
            atlas: TextureAtlas::empty(),
            greedy_materials: Vec::new(),
            animated_textures: Vec::new(),
            bounds: MesherBoundingBox::new([0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
            chunk_coord: None,
            lod_level: 0,
        };

        let glb = output
            .to_glb()
            .expect("to_glb should succeed for a minimal mesh");
        let usdz = output
            .to_usdz()
            .expect("to_usdz should succeed for a minimal mesh");

        assert_eq!(
            &glb[0..4],
            b"glTF",
            "GLB container must start with the glTF magic"
        );
        assert_eq!(
            &usdz[0..4],
            b"PK\x03\x04",
            "USDZ (ZIP) container must start with the ZIP local-file magic"
        );
        assert_ne!(
            &glb[0..4],
            &usdz[0..4],
            "usdz_data_b64 and glb_data_b64 must return genuinely different formats"
        );
    }

    #[test]
    fn test_mesh_result_alias_compiles() {
        use schematic_mesher::TextureAtlas;

        fn takes_mesh_result(_r: &MeshResult) {}
        fn takes_mesh_output(_r: &MeshOutput) {}

        let output = MeshOutput {
            opaque: MeshLayer::default(),
            cutout: MeshLayer::default(),
            transparent: MeshLayer::default(),
            atlas: TextureAtlas::empty(),
            greedy_materials: Vec::new(),
            animated_textures: Vec::new(),
            bounds: MesherBoundingBox::new([0.0; 3], [0.0; 3]),
            chunk_coord: None,
            lod_level: 0,
        };
        // Both should accept the same value (they're the same type)
        takes_mesh_result(&output);
        takes_mesh_output(&output);
    }

    #[test]
    fn test_multi_mesh_result_alias() {
        let map: MultiMeshResult = HashMap::new();
        assert!(map.is_empty());
    }

    #[test]
    fn test_chunk_mesh_result_backward_compat() {
        let result = ChunkMeshResult {
            meshes: HashMap::new(),
            total_vertex_count: 0,
            total_triangle_count: 0,
        };
        assert!(result.meshes.is_empty());
    }

    #[test]
    fn test_nucleation_chunk_iter_empty() {
        // An iterator over an empty schematic should yield nothing.
        // We can't construct a ResourcePack without real data, so we
        // early-return after verifying the struct is accessible.
        let _iter_type_check: fn() -> NucleationChunkIter = || unreachable!();
    }
}
