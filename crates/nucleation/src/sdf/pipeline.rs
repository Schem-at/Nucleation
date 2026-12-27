//! Unified, brick-pruned, streaming parallel voxelization pipeline.
//!
//! One engine powers:
//! - Bounded schematic creation (`VoxelPipeline::to_schematic`)
//! - In-place schematic editing (`VoxelPipeline::apply_to_schematic`)
//! - Infinite random-access chunk generation (`VoxelPipeline::generate_chunk_blocks`)
//!
//! All geometry, material fields, condition fields, fluid layers, and scatter
//! rules compile into ONE single CSE-deduplicated [`CompiledGraph`]. Coarse-to-fine
//! `16³ → 8³` conservative interval arithmetic skips empty regions and bulk-fills
//! guaranteed-interior regions without per-voxel SDF evaluation. Voxels stream
//! directly into region storage in bounded parallel slabs/batches using pre-resolved
//! palette indices, keeping peak memory proportional to the surface and output
//! rather than the full bounding box, with 100% deterministic output identical
//! across native parallel and single-threaded WASM builds.

use super::compile::{CompiledField, CompiledGraph, TaggedSample};
use super::field::Field;
use super::interval::Interval3;
use super::material::{
    eval_compiled_condition, eval_compiled_material, BlockTable, ChannelRegistry, CompiledMaterial,
    CompiledScatterRule, FluidLayer, LazyVoxelContext, Material, ScatterRule, YGradientCache,
    YSliceFill, NO_BLOCK,
};
use super::noise::hash01_3;
use crate::bounding_box::BoundingBox;
use crate::building::FillMode;
use crate::region::Region;
use crate::{BlockState, UniversalSchematic};

#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;

const CHUNK_SIZE: i32 = 16;
const BRICK_SIZE: i32 = 8;
const UNMAPPED_PALETTE: u32 = u32::MAX;
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_CHUNK_THRESHOLD: usize = 16;
#[cfg(not(target_arch = "wasm32"))]
const DEPTH_COLUMN_BATCH_SIZE: usize = 32;

/// Inclusive integer sampling bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleBounds {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

impl SampleBounds {
    pub fn new(min: [i32; 3], max: [i32; 3]) -> Result<Self, String> {
        Self::new_with_limit(min, max, super::MAX_SDF_SAMPLE_VOLUME)
    }

    pub fn new_with_limit(min: [i32; 3], max: [i32; 3], max_volume: u64) -> Result<Self, String> {
        super::checked_sample_volume_with_limit(min, max, max_volume)?;
        Ok(Self { min, max })
    }

    pub fn new_with_limits(
        min: [i32; 3],
        max: [i32; 3],
        limits: super::SdfLimits,
    ) -> Result<Self, String> {
        Self::new_with_limit(min, max, limits.max_sample_volume)
    }
}

/// Derive inclusive integer sampling bounds from a field's conservative AABB
/// using the default [`super::MAX_SDF_SAMPLE_VOLUME`] cap.
pub fn auto_bounds(field: &Field) -> Result<SampleBounds, String> {
    auto_bounds_with_limit(field, super::MAX_SDF_SAMPLE_VOLUME)
}

/// Derive inclusive integer sampling bounds from a field's conservative AABB
/// using an explicit sampling volume limit.
pub fn auto_bounds_with_limit(field: &Field, max_volume: u64) -> Result<SampleBounds, String> {
    let b = field.bounds().ok_or_else(|| {
        "field is unbounded (e.g. plane, noise, or uncounted repeat) — explicit bounds required"
            .to_string()
    })?;
    let min = [
        (b.min[0] - 1.0).floor() as i32,
        (b.min[1] - 1.0).floor() as i32,
        (b.min[2] - 1.0).floor() as i32,
    ];
    let max = [
        (b.max[0] + 1.0).ceil() as i32,
        (b.max[1] + 1.0).ceil() as i32,
        (b.max[2] + 1.0).ceil() as i32,
    ];
    SampleBounds::new_with_limit(min, max, max_volume)
}

/// Derive inclusive integer sampling bounds from a field's conservative AABB
/// using caller-provided [`super::SdfLimits`].
pub fn auto_bounds_with_limits(
    field: &Field,
    limits: super::SdfLimits,
) -> Result<SampleBounds, String> {
    auto_bounds_with_limit(field, limits.max_sample_volume)
}

/// Complete, immutable, reusable procedural voxelization recipe.
#[derive(Clone)]
pub struct VoxelPipeline {
    pub geometry: Field,
    pub material: Material,
    pub fluids: Vec<FluidLayer>,
    pub scatter: Vec<ScatterRule>,
    pub fill_mode: FillMode,
}

impl VoxelPipeline {
    pub fn new(geometry: Field, material: Material) -> Self {
        Self {
            geometry,
            material,
            fluids: Vec::new(),
            scatter: Vec::new(),
            fill_mode: FillMode::Replace,
        }
    }

    pub fn with_fluid(mut self, fluid: FluidLayer) -> Self {
        self.fluids.push(fluid);
        self
    }

    pub fn with_scatter(mut self, rule: ScatterRule) -> Self {
        self.scatter.push(rule);
        self
    }

    pub fn with_fill_mode(mut self, mode: FillMode) -> Self {
        self.fill_mode = mode;
        self
    }

    /// Compile the entire pipeline (geometry + all material/condition/fluid/scatter
    /// fields) into one CSE-deduplicated [`CompiledPipeline`].
    pub fn compile(&self) -> Result<CompiledPipeline, String> {
        self.geometry.validate().map_err(|e| e.to_string())?;
        for f in &self.fluids {
            f.field.validate().map_err(|e| e.to_string())?;
        }
        let mut reg = ChannelRegistry::default();
        reg.scan_material(&self.material);
        for rule in &self.scatter {
            reg.scan_condition(&rule.condition);
            reg.needs_exposed = true;
        }
        reg.material_aux_count = reg.aux_fields.len();

        let mut fluid_root_indices = Vec::with_capacity(self.fluids.len());
        for fluid in &self.fluids {
            let aux_idx = reg.register_field(&fluid.field);
            fluid_root_indices.push(1 + aux_idx);
        }

        let mut all_roots = Vec::with_capacity(1 + reg.aux_fields.len());
        all_roots.push(self.geometry.clone());
        all_roots.extend(reg.aux_fields.iter().cloned());

        let graph = CompiledGraph::compile(&all_roots);
        if graph.has_tags() {
            reg.needs_tags = true;
        }
        let geometry_compiled = CompiledField::compile(&self.geometry);

        let mut block_table = BlockTable::default();
        let mut y_cache_slots = 0usize;
        let compiled_material =
            CompiledMaterial::compile(&self.material, &reg, &mut block_table, &mut y_cache_slots);
        let fluid_block_ids = self
            .fluids
            .iter()
            .map(|f| block_table.intern(&f.block))
            .collect();
        let compiled_scatter = self
            .scatter
            .iter()
            .map(|r| CompiledScatterRule::compile(r, &reg, &mut block_table))
            .collect();

        Ok(CompiledPipeline {
            graph,
            geometry_compiled,
            registry: reg,
            compiled_material,
            block_table,
            y_cache_slots,
            fluid_block_ids,
            fluid_root_indices,
            compiled_scatter,
            fill_mode: self.fill_mode.clone(),
        })
    }

    /// Rasterize into a brand-new [`UniversalSchematic`] using default limits.
    pub fn to_schematic(
        &self,
        bounds: Option<SampleBounds>,
        name: &str,
    ) -> Result<UniversalSchematic, String> {
        self.to_schematic_with_limits(bounds, name, super::SdfLimits::default())
    }

    /// Rasterize into a brand-new [`UniversalSchematic`] with explicit [`super::SdfLimits`].
    pub fn to_schematic_with_limits(
        &self,
        bounds: Option<SampleBounds>,
        name: &str,
        limits: super::SdfLimits,
    ) -> Result<UniversalSchematic, String> {
        let bounds = match bounds {
            Some(b) => {
                super::checked_sample_volume_with_limit(b.min, b.max, limits.max_sample_volume)?;
                b
            }
            None => auto_bounds_with_limits(&self.geometry, limits)?,
        };
        let compiled = self.compile()?;
        let mut schematic = UniversalSchematic::new(name.to_string());
        compiled.apply_to_schematic(&mut schematic, bounds);
        Ok(schematic)
    }

    /// Rasterize onto an existing [`UniversalSchematic`] respecting `self.fill_mode`
    /// using default limits.
    pub fn apply_to_schematic(
        &self,
        schematic: &mut UniversalSchematic,
        bounds: Option<SampleBounds>,
    ) -> Result<(), String> {
        self.apply_to_schematic_with_limits(schematic, bounds, super::SdfLimits::default())
    }

    /// Rasterize onto an existing [`UniversalSchematic`] respecting `self.fill_mode`
    /// with explicit [`super::SdfLimits`].
    pub fn apply_to_schematic_with_limits(
        &self,
        schematic: &mut UniversalSchematic,
        bounds: Option<SampleBounds>,
        limits: super::SdfLimits,
    ) -> Result<(), String> {
        let bounds = match bounds {
            Some(b) => {
                super::checked_sample_volume_with_limit(b.min, b.max, limits.max_sample_volume)?;
                b
            }
            None => auto_bounds_with_limits(&self.geometry, limits)?,
        };
        let compiled = self.compile()?;
        compiled.apply_to_schematic(schematic, bounds);
        Ok(())
    }
}

/// Precompiled pipeline ready to rasterize many schematics or infinite chunks
/// with zero recompilation overhead.
#[derive(Clone)]
pub struct CompiledPipeline {
    graph: CompiledGraph,
    geometry_compiled: CompiledField,
    registry: ChannelRegistry,
    compiled_material: CompiledMaterial,
    block_table: BlockTable,
    y_cache_slots: usize,
    fluid_block_ids: Vec<u32>,
    fluid_root_indices: Vec<usize>,
    compiled_scatter: Vec<CompiledScatterRule>,
    fill_mode: FillMode,
}

impl CompiledPipeline {
    pub fn graph_instruction_count(&self) -> usize {
        self.graph.instruction_count()
    }

    /// True if guaranteed-interior (`non_positive()`) bricks can skip evaluating
    /// the compiled SDF graph completely.
    #[inline]
    fn can_skip_graph_in_interior(&self) -> bool {
        !self.registry.needs_distance
            && !self.registry.needs_tags
            && self.registry.material_aux_count == 0
    }

    /// Rasterize a bounded 3D box into `schematic`, using coarse-to-fine
    /// `16³ → 8³` interval pruning, streaming slab/column execution, and
    /// direct bulk storage writes.
    pub fn apply_to_schematic(&self, schematic: &mut UniversalSchematic, bounds: SampleBounds) {
        let (x0, y0, z0) = (bounds.min[0], bounds.min[1], bounds.min[2]);
        let (x1, y1, z1) = (bounds.max[0], bounds.max[1], bounds.max[2]);
        schematic.ensure_bounds((x0, y0, z0), (x1, y1, z1));

        let region = &mut schematic.default_region;
        let region_was_empty = region.is_fresh_empty();
        let allowed_existing: Option<Vec<bool>> = match &self.fill_mode {
            FillMode::Replace => None,
            FillMode::KeepExisting if region_was_empty => None,
            _ => Some(
                (0..region.palette.len())
                    .map(|i| self.fill_mode.allows(region.palette.get(i)))
                    .collect(),
            ),
        };
        let assume_all_air = region_was_empty && allowed_existing.is_none();
        let chunked_info = region.chunked_grid_info();
        let grid_origin = chunked_info.map(|(orig, _)| orig).unwrap_or((x0, y0, z0));

        let cx0 = div_floor_16(x0 - grid_origin.0);
        let cx1 = div_floor_16(x1 - grid_origin.0);
        let cy0 = div_floor_16(y0 - grid_origin.1);
        let cy1 = div_floor_16(y1 - grid_origin.1);
        let cz0 = div_floor_16(z0 - grid_origin.2);
        let cz1 = div_floor_16(z1 - grid_origin.2);

        let mut local_to_region = vec![UNMAPPED_PALETTE; self.block_table.blocks.len()];
        let mut cleared_any_non_air = false;
        let mut all_scatter: Vec<(i32, i32, i32, u32)> = Vec::new();
        let mut row_buf = [0u32; 16];

        if !self.registry.needs_depth {
            // Stream one 16-block-high Y slab at a time so peak memory scales with
            // a single surface cross-section rather than the entire volume.
            let mut xz_coords =
                Vec::with_capacity(((cx1 - cx0 + 1) * (cz1 - cz0 + 1)) as usize);
            for cx in cx0..=cx1 {
                for cz in cz0..=cz1 {
                    xz_coords.push((cx, cz));
                }
            }

            for cy in cy0..=cy1 {
                let slab_y0 = grid_origin.1 + cy * CHUNK_SIZE;
                let slab_graph =
                    self.specialized_to([x0, slab_y0, z0], [x1, slab_y0 + CHUNK_SIZE - 1, z1]);
                let graph = slab_graph.as_ref().unwrap_or(&self.graph);
                #[cfg(not(target_arch = "wasm32"))]
                {
                    if xz_coords.len() >= PARALLEL_CHUNK_THRESHOLD {
                        let results: Vec<ChunkOutput> = xz_coords
                            .par_iter()
                            .map(|&(cx, cz)| {
                                self.eval_chunk_16(
                                    graph,
                                    grid_origin,
                                    cx,
                                    cy,
                                    cz,
                                    bounds,
                                    None,
                                )
                            })
                            .collect();
                        for (idx, chunk_out) in results.into_iter().enumerate() {
                            let (cx, cz) = xz_coords[idx];
                            self.flush_chunk_output(
                                region,
                                chunked_info.is_some(),
                                grid_origin,
                                cx,
                                cy,
                                cz,
                                bounds,
                                chunk_out,
                                assume_all_air,
                                allowed_existing.as_deref(),
                                &mut local_to_region,
                                &mut row_buf,
                                &mut cleared_any_non_air,
                                &mut all_scatter,
                            );
                        }
                    } else {
                        for &(cx, cz) in &xz_coords {
                            let chunk_out =
                                self.eval_chunk_16(graph, grid_origin, cx, cy, cz, bounds, None);
                            self.flush_chunk_output(
                                region,
                                chunked_info.is_some(),
                                grid_origin,
                                cx,
                                cy,
                                cz,
                                bounds,
                                chunk_out,
                                assume_all_air,
                                allowed_existing.as_deref(),
                                &mut local_to_region,
                                &mut row_buf,
                                &mut cleared_any_non_air,
                                &mut all_scatter,
                            );
                        }
                    }
                }
                #[cfg(target_arch = "wasm32")]
                {
                    for &(cx, cz) in &xz_coords {
                        let chunk_out = self.eval_chunk_16(graph, grid_origin, cx, cy, cz, bounds, None);
                        self.flush_chunk_output(
                            region,
                            chunked_info.is_some(),
                            grid_origin,
                            cx,
                            cy,
                            cz,
                            bounds,
                            chunk_out,
                            assume_all_air,
                            allowed_existing.as_deref(),
                            &mut local_to_region,
                            &mut row_buf,
                            &mut cleared_any_non_air,
                            &mut all_scatter,
                        );
                    }
                }
            }
        } else {
            // Single-pass top-to-bottom 16×16 column tiles, streamed in bounded
            // parallel batches so peak scratch stays small even on huge volumes.
            let mut columns = Vec::with_capacity(((cx1 - cx0 + 1) * (cz1 - cz0 + 1)) as usize);
            for cx in cx0..=cx1 {
                for cz in cz0..=cz1 {
                    columns.push((cx, cz));
                }
            }

            #[cfg(not(target_arch = "wasm32"))]
            {
                for batch in columns.chunks(DEPTH_COLUMN_BATCH_SIZE) {
                    let batch_outputs: Vec<Vec<(i32, ChunkOutput)>> = if batch.len() >= 4 {
                        batch
                            .par_iter()
                            .map(|&(cx, cz)| {
                                self.eval_depth_column_16(grid_origin, cx, cz, cy0, cy1, bounds)
                            })
                            .collect()
                    } else {
                        batch
                            .iter()
                            .map(|&(cx, cz)| {
                                self.eval_depth_column_16(grid_origin, cx, cz, cy0, cy1, bounds)
                            })
                            .collect()
                    };
                    for (&(cx, cz), col_chunks) in batch.iter().zip(batch_outputs) {
                        for (cy, chunk_out) in col_chunks {
                            self.flush_chunk_output(
                                region,
                                chunked_info.is_some(),
                                grid_origin,
                                cx,
                                cy,
                                cz,
                                bounds,
                                chunk_out,
                                assume_all_air,
                                allowed_existing.as_deref(),
                                &mut local_to_region,
                                &mut row_buf,
                                &mut cleared_any_non_air,
                                &mut all_scatter,
                            );
                        }
                    }
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                for &(cx, cz) in &columns {
                    let col_chunks =
                        self.eval_depth_column_16(grid_origin, cx, cz, cy0, cy1, bounds);
                    for (cy, chunk_out) in col_chunks {
                        self.flush_chunk_output(
                            region,
                            chunked_info.is_some(),
                            grid_origin,
                            cx,
                            cy,
                            cz,
                            bounds,
                            chunk_out,
                            assume_all_air,
                            allowed_existing.as_deref(),
                            &mut local_to_region,
                            &mut row_buf,
                            &mut cleared_any_non_air,
                            &mut all_scatter,
                        );
                    }
                }
            }
        }

        region.finish_bulk_write(cleared_any_non_air);

        // Pass 2: scatter decorations (only overwrite air/empty cells so solid geometry always wins)
        if !all_scatter.is_empty() {
            for (x, y, z, local_id) in all_scatter {
                let existing = schematic.get_block(x, y, z);
                let is_air = existing.is_none_or(|b| {
                    crate::universal_schematic::is_air(b.get_name())
                });
                if is_air {
                    schematic.set_block(x, y, z, &self.block_table.blocks[local_id as usize]);
                }
            }
        }
    }

    /// Generate all non-air blocks for a 16×16 chunk column `(cx, cz)` over
    /// `min_y..=max_y`. Used directly by [`crate::world_generation::SdfChunkSource`].
    pub fn generate_chunk_blocks(
        &self,
        x0: i32,
        z0: i32,
        min_y: i32,
        max_y: i32,
    ) -> Vec<(i32, i32, i32, BlockState)> {
        let bounds = SampleBounds {
            min: [x0, min_y, z0],
            max: [x0 + 15, max_y, z0 + 15],
        };
        let grid_origin = (x0, min_y, z0);
        let cy0 = 0;
        let cy1 = div_floor_16(max_y - min_y);

        let chunks: Vec<(i32, ChunkOutput)> = if self.registry.needs_depth {
            self.eval_depth_column_16(grid_origin, 0, 0, cy0, cy1, bounds)
        } else {
            let column_graph = self.specialized_to(bounds.min, bounds.max);
            let graph = column_graph.as_ref().unwrap_or(&self.graph);
            (cy0..=cy1)
                .map(|cy| (cy, self.eval_chunk_16(graph, grid_origin, 0, cy, 0, bounds, None)))
                .collect()
        };

        let static_len = self.block_table.blocks.len() as u32;
        let mut out = Vec::new();
        let mut scatter = Vec::new();

        for (cy, chunk_out) in chunks {
            let chunk_y0 = min_y + cy * CHUNK_SIZE;
            let by0 = chunk_y0.max(min_y);
            let by1 = (chunk_y0 + CHUNK_SIZE - 1).min(max_y);
            match chunk_out {
                ChunkOutput::Empty => {}
                ChunkOutput::Uniform(local_id) => {
                    let block = &self.block_table.blocks[local_id as usize];
                    for y in by0..=by1 {
                        for z in z0..=z0 + 15 {
                            for x in x0..=x0 + 15 {
                                out.push((x, y, z, block.clone()));
                            }
                        }
                    }
                }
                ChunkOutput::Cells {
                    cells,
                    dynamic_blocks,
                    scatter: chunk_scatter,
                } => {
                    for y in by0..=by1 {
                        let ly = (y - chunk_y0) as usize;
                        for z in z0..=z0 + 15 {
                            let lz = (z - z0) as usize;
                            let row_base = (ly << 8) | (lz << 4);
                            for lx in 0..16usize {
                                let id = cells[row_base | lx];
                                if id != NO_BLOCK {
                                    let block = if id < static_len {
                                        &self.block_table.blocks[id as usize]
                                    } else {
                                        &dynamic_blocks[(id - static_len) as usize]
                                    };
                                    out.push((x0 + lx as i32, y, z, block.clone()));
                                }
                            }
                        }
                    }
                    scatter.extend(chunk_scatter);
                }
            }
        }

        for (x, y, z, local_id) in scatter {
            if x >= x0 && x < x0 + 16 && z >= z0 && z < z0 + 16 && y >= min_y && y <= max_y {
                out.push((x, y, z, self.block_table.blocks[local_id as usize].clone()));
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_chunk_output(
        &self,
        region: &mut Region,
        is_chunked: bool,
        grid_origin: (i32, i32, i32),
        cx: i32,
        cy: i32,
        cz: i32,
        bounds: SampleBounds,
        chunk_out: ChunkOutput,
        assume_all_air: bool,
        allowed_existing: Option<&[bool]>,
        local_to_region: &mut [u32],
        row_buf: &mut [u32; 16],
        cleared_any_non_air: &mut bool,
        all_scatter: &mut Vec<(i32, i32, i32, u32)>,
    ) {
        let chunk_x0 = grid_origin.0 + cx * CHUNK_SIZE;
        let chunk_y0 = grid_origin.1 + cy * CHUNK_SIZE;
        let chunk_z0 = grid_origin.2 + cz * CHUNK_SIZE;
        let bx0 = chunk_x0.max(bounds.min[0]);
        let bx1 = (chunk_x0 + CHUNK_SIZE - 1).min(bounds.max[0]);
        let by0 = chunk_y0.max(bounds.min[1]);
        let by1 = (chunk_y0 + CHUNK_SIZE - 1).min(bounds.max[1]);
        let bz0 = chunk_z0.max(bounds.min[2]);
        let bz1 = (chunk_z0 + CHUNK_SIZE - 1).min(bounds.max[2]);
        let is_full_chunk = bx0 == chunk_x0
            && bx1 == chunk_x0 + 15
            && by0 == chunk_y0
            && by1 == chunk_y0 + 15
            && bz0 == chunk_z0
            && bz1 == chunk_z0 + 15;
        let static_len = self.block_table.blocks.len() as u32;
        let air_idx = region.cached_air_index();

        match chunk_out {
            ChunkOutput::Empty => {}
            ChunkOutput::Uniform(local_id) => {
                let reg_idx = self.resolve_palette(
                    local_id,
                    &[],
                    region,
                    local_to_region,
                    static_len,
                );
                if assume_all_air && is_chunked && is_full_chunk {
                    region.bulk_set_aligned_chunk_uniform_fresh(
                        cx as usize,
                        cy as usize,
                        cz as usize,
                        reg_idx,
                        (chunk_x0, chunk_y0, chunk_z0),
                    );
                } else {
                    let cleared = region.bulk_fill_box_uniform(
                        (bx0, by0, bz0),
                        (bx1, by1, bz1),
                        reg_idx,
                        assume_all_air,
                        allowed_existing,
                    );
                    *cleared_any_non_air |= cleared;
                }
            }
            ChunkOutput::Cells {
                mut cells,
                dynamic_blocks,
                scatter,
            } => {
                if !scatter.is_empty() {
                    all_scatter.extend(scatter);
                }
                if assume_all_air && is_chunked {
                    // Remap local block IDs -> region palette indices directly in-place
                    // and move the 16 KB buffer straight into Chunked storage (zero copy!).
                    let mut non_air = 0usize;
                    let mut first_val = u32::MAX;
                    let mut all_same = is_full_chunk;
                    let mut min_x = i32::MAX;
                    let mut min_y = i32::MAX;
                    let mut min_z = i32::MAX;
                    let mut max_x = i32::MIN;
                    let mut max_y = i32::MIN;
                    let mut max_z = i32::MIN;

                    if !is_full_chunk {
                        // Ensure out-of-bounds slots in partial edge chunks hold `air_idx`.
                        for cell in cells.iter_mut() {
                            if *cell == NO_BLOCK {
                                *cell = air_idx;
                            }
                        }
                    }

                    for y in by0..=by1 {
                        let ly = (y - chunk_y0) as usize;
                        for z in bz0..=bz1 {
                            let lz = (z - chunk_z0) as usize;
                            let row_base = (ly << 8) | (lz << 4);
                            let rx0 = (bx0 - chunk_x0) as usize;
                            let rx1 = (bx1 - chunk_x0) as usize;
                            for rx in rx0..=rx1 {
                                let local_id = cells[row_base | rx];
                                let reg_idx = if local_id == NO_BLOCK {
                                    air_idx
                                } else {
                                    self.resolve_palette(
                                        local_id,
                                        &dynamic_blocks,
                                        region,
                                        local_to_region,
                                        static_len,
                                    )
                                };
                                cells[row_base | rx] = reg_idx;
                                if first_val == u32::MAX {
                                    first_val = reg_idx;
                                } else if reg_idx != first_val {
                                    all_same = false;
                                }
                                if reg_idx != air_idx {
                                    non_air += 1;
                                    let wx = chunk_x0 + rx as i32;
                                    min_x = min_x.min(wx);
                                    min_y = min_y.min(y);
                                    min_z = min_z.min(z);
                                    max_x = max_x.max(wx);
                                    max_y = max_y.max(y);
                                    max_z = max_z.max(z);
                                }
                            }
                        }
                    }

                    if non_air == 0 {
                        // Chunk ended up completely air; leave Chunk::Uniform(air).
                    } else if all_same && is_full_chunk {
                        region.bulk_set_aligned_chunk_uniform_fresh(
                            cx as usize,
                            cy as usize,
                            cz as usize,
                            first_val,
                            (chunk_x0, chunk_y0, chunk_z0),
                        );
                    } else {
                        let local_bounds = Some(BoundingBox::new(
                            (min_x, min_y, min_z),
                            (max_x, max_y, max_z),
                        ));
                        region.bulk_write_aligned_chunk_fresh(
                            cx as usize,
                            cy as usize,
                            cz as usize,
                            cells,
                            non_air,
                            local_bounds,
                        );
                    }
                } else {
                    let rx0 = (bx0 - chunk_x0) as usize;
                    let rx1 = (bx1 - chunk_x0) as usize;
                    let row_len = rx1 - rx0 + 1;
                    for y in by0..=by1 {
                        let ly = (y - chunk_y0) as usize;
                        for z in bz0..=bz1 {
                            let lz = (z - chunk_z0) as usize;
                            let row_base = (ly << 8) | (lz << 4);
                            let mut any = false;
                            for i in 0..row_len {
                                let local_id = cells[row_base | (rx0 + i)];
                                if local_id == NO_BLOCK {
                                    row_buf[i] = NO_BLOCK;
                                } else {
                                    any = true;
                                    row_buf[i] = self.resolve_palette(
                                        local_id,
                                        &dynamic_blocks,
                                        region,
                                        local_to_region,
                                        static_len,
                                    );
                                }
                            }
                            if any {
                                let cleared = region.bulk_write_row(
                                    y,
                                    z,
                                    bx0,
                                    &row_buf[..row_len],
                                    NO_BLOCK,
                                    assume_all_air,
                                    allowed_existing,
                                );
                                *cleared_any_non_air |= cleared;
                            }
                        }
                    }
                }
            }
        }
    }

    #[inline]
    fn resolve_palette(
        &self,
        local_id: u32,
        dynamic_blocks: &[BlockState],
        region: &mut Region,
        local_to_region: &mut [u32],
        static_len: u32,
    ) -> u32 {
        if local_id < static_len {
            let cached = local_to_region[local_id as usize];
            if cached != UNMAPPED_PALETTE {
                return cached;
            }
            let idx = region.get_or_insert_in_palette(&self.block_table.blocks[local_id as usize])
                as u32;
            local_to_region[local_id as usize] = idx;
            idx
        } else {
            region.get_or_insert_in_palette(&dynamic_blocks[(local_id - static_len) as usize])
                as u32
        }
    }

    /// Evaluate a single `16×16×16` chunk (when `needs_depth == false`),
    /// or one `16×16×16` vertical slice of a depth column when `col_depth` is `Some`.
    /// `graph` is [`Self::graph`] or a version of it specialized to a box around
    /// the chunk.
    #[allow(clippy::too_many_arguments)]
    fn eval_chunk_16(
        &self,
        graph: &CompiledGraph,
        grid_origin: (i32, i32, i32),
        cx: i32,
        cy: i32,
        cz: i32,
        bounds: SampleBounds,
        mut col_depth: Option<&mut [i32; 256]>,
    ) -> ChunkOutput {
        let chunk_x0 = grid_origin.0 + cx * CHUNK_SIZE;
        let chunk_y0 = grid_origin.1 + cy * CHUNK_SIZE;
        let chunk_z0 = grid_origin.2 + cz * CHUNK_SIZE;
        let bx0 = chunk_x0.max(bounds.min[0]);
        let bx1 = (chunk_x0 + CHUNK_SIZE - 1).min(bounds.max[0]);
        let by0 = chunk_y0.max(bounds.min[1]);
        let by1 = (chunk_y0 + CHUNK_SIZE - 1).min(bounds.max[1]);
        let bz0 = chunk_z0.max(bounds.min[2]);
        let bz1 = (chunk_z0 + CHUNK_SIZE - 1).min(bounds.max[2]);

        let box3 = Interval3::from_box(
            [bx0 as f32 + 0.5, by0 as f32 + 0.5, bz0 as f32 + 0.5],
            [bx1 as f32 + 0.5, by1 as f32 + 0.5, bz1 as f32 + 0.5],
        );
        let geom_iv = graph.eval_interval(0, box3);

        let mut any_fluid = false;
        if !self.fluid_root_indices.is_empty() && !geom_iv.non_positive() {
            for &fluid_root in &self.fluid_root_indices {
                if !graph.eval_interval(fluid_root, box3).strictly_positive() {
                    any_fluid = true;
                    break;
                }
            }
        }

        // Case 1: Guaranteed completely outside the surface and no fluids!
        if geom_iv.strictly_positive() && !any_fluid {
            if let Some(depths) = col_depth.as_deref_mut() {
                depths.fill(0);
            }
            return ChunkOutput::Empty;
        }

        // Case 2: Guaranteed completely inside the surface!
        if geom_iv.non_positive() {
            let chunk_h = by1 - by0 + 1;
            if self.compiled_scatter.is_empty() {
                if let Some(solid_id) = self.compiled_material.uniform_solid_id() {
                    if let Some(depths) = col_depth.as_deref_mut() {
                        for d in depths.iter_mut() {
                            *d += chunk_h;
                        }
                    }
                    return ChunkOutput::Uniform(solid_id);
                }
                if self.compiled_material.is_skip() {
                    if let Some(depths) = col_depth.as_deref_mut() {
                        for d in depths.iter_mut() {
                            *d += chunk_h;
                        }
                    }
                    return ChunkOutput::Empty;
                }
            }

            if self.can_skip_graph_in_interior() {
                return self.eval_interior_chunk_16(
                    chunk_x0,
                    chunk_y0,
                    chunk_z0,
                    bx0,
                    bx1,
                    by0,
                    by1,
                    bz0,
                    bz1,
                    col_depth,
                );
            }
        }

        // Case 3: Mixed (surface) chunk or interior chunk needing distance/tags/aux.
        // Only the parts of the field that reach this chunk are evaluated.
        let chunk_graph = graph.specialized(box3);
        let graph = chunk_graph.as_ref().unwrap_or(graph);
        // Subdivide into up to 8×8×8 sub-bricks!
        // When tracking column depth, process the top 8-layer (sy_off = 8) BEFORE the bottom 8-layer (sy_off = 0).
        let mut cells: Option<Box<[u32; 4096]>> = None;
        let mut dynamic_blocks: Vec<BlockState> = Vec::new();
        let mut scatter: Vec<(i32, i32, i32, u32)> = Vec::new();
        let mut y_cache = YGradientCache::new(self.y_cache_slots);

        let aux_len = self.registry.aux_fields.len();
        let num_roots = 1 + aux_len;
        let mut row_f32 = vec![0.0f32; 8 * num_roots];
        let mut row_tagged = [TaggedSample::plain(0.0); 8];
        let mut row_aux = vec![0.0f32; 8 * aux_len];

        let y_halves: [i32; 2] = if col_depth.is_some() { [8, 0] } else { [0, 8] };

        for sy_off in y_halves {
            let sub_y0 = (chunk_y0 + sy_off).max(by0);
            let sub_y1 = (chunk_y0 + sy_off + BRICK_SIZE - 1).min(by1);
            if sub_y0 > sub_y1 {
                continue;
            }
            for sz_off in [0, 8] {
                let sub_z0 = (chunk_z0 + sz_off).max(bz0);
                let sub_z1 = (chunk_z0 + sz_off + BRICK_SIZE - 1).min(bz1);
                if sub_z0 > sub_z1 {
                    continue;
                }
                for sx_off in [0, 8] {
                    let sub_x0 = (chunk_x0 + sx_off).max(bx0);
                    let sub_x1 = (chunk_x0 + sx_off + BRICK_SIZE - 1).min(bx1);
                    if sub_x0 > sub_x1 {
                        continue;
                    }

                    let sub_box = Interval3::from_box(
                        [
                            sub_x0 as f32 + 0.5,
                            sub_y0 as f32 + 0.5,
                            sub_z0 as f32 + 0.5,
                        ],
                        [
                            sub_x1 as f32 + 0.5,
                            sub_y1 as f32 + 0.5,
                            sub_z1 as f32 + 0.5,
                        ],
                    );
                    let sub_geom_iv = graph.eval_interval(0, sub_box);
                    let mut sub_has_fluid = false;
                    if any_fluid && !sub_geom_iv.non_positive() {
                        for &fluid_root in &self.fluid_root_indices {
                            if !graph
                                .eval_interval(fluid_root, sub_box)
                                .strictly_positive()
                            {
                                sub_has_fluid = true;
                                break;
                            }
                        }
                    }

                    if sub_geom_iv.strictly_positive() && !sub_has_fluid {
                        if let Some(depths) = col_depth.as_deref_mut() {
                            for z in sub_z0..=sub_z1 {
                                let lz = (z - chunk_z0) as usize;
                                for x in sub_x0..=sub_x1 {
                                    let lx = (x - chunk_x0) as usize;
                                    depths[(lz << 4) | lx] = 0;
                                }
                            }
                        }
                        continue;
                    }

                    // Fast interior 8³ sub-brick!
                    if sub_geom_iv.non_positive() {
                        if self.compiled_scatter.is_empty() {
                            if let Some(solid_id) = self.compiled_material.uniform_solid_id() {
                                let buf = cells.get_or_insert_with(|| Box::new([NO_BLOCK; 4096]));
                                for y in sub_y0..=sub_y1 {
                                    let ly = (y - chunk_y0) as usize;
                                    for z in sub_z0..=sub_z1 {
                                        let lz = (z - chunk_z0) as usize;
                                        let rx0 = (sub_x0 - chunk_x0) as usize;
                                        let rx1 = (sub_x1 - chunk_x0) as usize;
                                        let base = (ly << 8) | (lz << 4);
                                        buf[base + rx0..=base + rx1].fill(solid_id);
                                    }
                                }
                                if let Some(depths) = col_depth.as_deref_mut() {
                                    let sh = sub_y1 - sub_y0 + 1;
                                    for z in sub_z0..=sub_z1 {
                                        let lz = (z - chunk_z0) as usize;
                                        for x in sub_x0..=sub_x1 {
                                            let lx = (x - chunk_x0) as usize;
                                            depths[(lz << 4) | lx] += sh;
                                        }
                                    }
                                }
                                continue;
                            }
                            if self.compiled_material.is_skip() {
                                if let Some(depths) = col_depth.as_deref_mut() {
                                    let sh = sub_y1 - sub_y0 + 1;
                                    for z in sub_z0..=sub_z1 {
                                        let lz = (z - chunk_z0) as usize;
                                        for x in sub_x0..=sub_x1 {
                                            let lx = (x - chunk_x0) as usize;
                                            depths[(lz << 4) | lx] += sh;
                                        }
                                    }
                                }
                                continue;
                            }
                        }

                        if self.can_skip_graph_in_interior() {
                            let known_interior_exposed = if self.registry.needs_exposed {
                                self.is_padded_box_non_positive(
                                    sub_x0, sub_x1, sub_y0, sub_y1, sub_z0, sub_z1,
                                )
                            } else {
                                true
                            };
                            let buf = cells.get_or_insert_with(|| Box::new([NO_BLOCK; 4096]));
                            self.fill_interior_box_into_cells(
                                chunk_x0,
                                chunk_y0,
                                chunk_z0,
                                sub_x0,
                                sub_x1,
                                sub_y0,
                                sub_y1,
                                sub_z0,
                                sub_z1,
                                known_interior_exposed,
                                col_depth.as_deref_mut(),
                                buf,
                                &mut y_cache,
                                &mut dynamic_blocks,
                                &mut scatter,
                            );
                            continue;
                        }
                    }

                    // Mixed 8³ sub-brick: evaluate along full 8-wide contiguous X rows!
                    let brick_graph = graph.specialized(sub_box);
                    let graph = brick_graph.as_ref().unwrap_or(graph);
                    let row_len = (sub_x1 - sub_x0 + 1) as usize;
                    let sign_only_root0 = !self.registry.needs_distance;
                    let static_len = self.block_table.blocks.len() as u32;
                    let y_iter_desc = col_depth.is_some();
                    let sub_h = (sub_y1 - sub_y0 + 1) as usize;

                    for yi in 0..sub_h {
                        let y = if y_iter_desc {
                            sub_y1 - yi as i32
                        } else {
                            sub_y0 + yi as i32
                        };
                        let fy = y as f32 + 0.5;
                        let ly = (y - chunk_y0) as usize;

                        for z in sub_z0..=sub_z1 {
                            let fz = z as f32 + 0.5;
                            let lz = (z - chunk_z0) as usize;
                            let row_base = (ly << 8) | (lz << 4);

                            if self.registry.needs_tags {
                                graph.eval_row_x_tagged(
                                    sub_x0,
                                    row_len,
                                    fy,
                                    fz,
                                    &mut row_tagged[..row_len],
                                    &mut row_aux,
                                );
                            } else {
                                graph.eval_row_x_f32(
                                    sub_x0,
                                    row_len,
                                    fy,
                                    fz,
                                    sign_only_root0,
                                    &mut row_f32,
                                );
                            }

                            #[allow(clippy::needless_range_loop)]
                            for k in 0..row_len {
                                let x = sub_x0 + k as i32;
                                let lx = (x - chunk_x0) as usize;
                                let (sample, aux_slice): (TaggedSample, &[f32]) =
                                    if self.registry.needs_tags {
                                        let base = k * aux_len;
                                        (row_tagged[k], &row_aux[base..base + aux_len])
                                    } else {
                                        let base = k * num_roots;
                                        (
                                            TaggedSample::plain(row_f32[base]),
                                            &row_f32[base + 1..base + num_roots],
                                        )
                                    };

                                if sample.distance > 0.0 {
                                    if let Some(depths) = col_depth.as_deref_mut() {
                                        depths[(lz << 4) | lx] = 0;
                                    }
                                    if sub_has_fluid {
                                        for (fi, &fluid_root) in
                                            self.fluid_root_indices.iter().enumerate()
                                        {
                                            let aux_idx = fluid_root - 1;
                                            if aux_slice[aux_idx] <= 0.0 {
                                                let buf = cells.get_or_insert_with(|| {
                                                    Box::new([NO_BLOCK; 4096])
                                                });
                                                buf[row_base | lx] = self.fluid_block_ids[fi];
                                                break;
                                            }
                                        }
                                    }
                                    continue;
                                }

                                let depth_below_surface =
                                    if let Some(depths) = col_depth.as_deref_mut() {
                                        let slot = &mut depths[(lz << 4) | lx];
                                        let d = *slot;
                                        *slot = d + 1;
                                        d
                                    } else {
                                        0
                                    };

                                let mut ctx = LazyVoxelContext::new(
                                    x,
                                    y,
                                    z,
                                    sample.distance,
                                    depth_below_surface,
                                    sample.material_id,
                                    sample.blend_material_id,
                                    sample.blend_weight,
                                    aux_slice,
                                    &self.geometry_compiled,
                                    false,
                                );

                                let placed_id = eval_compiled_material(
                                    &self.compiled_material,
                                    &mut ctx,
                                    &mut y_cache,
                                    static_len,
                                    &mut dynamic_blocks,
                                );
                                if placed_id != NO_BLOCK {
                                    let buf =
                                        cells.get_or_insert_with(|| Box::new([NO_BLOCK; 4096]));
                                    buf[row_base | lx] = placed_id;
                                }

                                if !self.compiled_scatter.is_empty() {
                                    self.eval_scatter_for_voxel(
                                        &mut ctx,
                                        placed_id,
                                        static_len,
                                        &dynamic_blocks,
                                        &mut scatter,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        match cells {
            None => {
                if scatter.is_empty() {
                    ChunkOutput::Empty
                } else {
                    ChunkOutput::Cells {
                        cells: Box::new([NO_BLOCK; 4096]),
                        dynamic_blocks,
                        scatter,
                    }
                }
            }
            Some(buf) => ChunkOutput::Cells {
                cells: buf,
                dynamic_blocks,
                scatter,
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_interior_chunk_16(
        &self,
        chunk_x0: i32,
        chunk_y0: i32,
        chunk_z0: i32,
        bx0: i32,
        bx1: i32,
        by0: i32,
        by1: i32,
        bz0: i32,
        bz1: i32,
        mut col_depth: Option<&mut [i32; 256]>,
    ) -> ChunkOutput {
        let known_interior_exposed = if self.registry.needs_exposed {
            self.is_padded_box_non_positive(bx0, bx1, by0, by1, bz0, bz1)
        } else {
            true
        };

        let mut y_cache = YGradientCache::new(self.y_cache_slots);
        let run_scatter = !self.compiled_scatter.is_empty() && !known_interior_exposed;

        // Zero-allocation fast path when a full or clipped interior chunk resolves
        // to a single uniform block across all Y slices (e.g. deep interior of a
        // layered material falling through to a Y gradient band).
        if !run_scatter {
            let eff_mat = if let Some(depths) = col_depth.as_deref() {
                let mut min_d = i32::MAX;
                for z in bz0..=bz1 {
                    let lz = (z - chunk_z0) as usize;
                    for x in bx0..=bx1 {
                        let lx = (x - chunk_x0) as usize;
                        min_d = min_d.min(depths[(lz << 4) | lx]);
                    }
                }
                self.compiled_material.simplify_for_min_depth(min_d)
            } else {
                Some(&self.compiled_material)
            };
            match eff_mat {
                None => {
                    if let Some(depths) = col_depth.as_deref_mut() {
                        let ch = by1 - by0 + 1;
                        for z in bz0..=bz1 {
                            let lz = (z - chunk_z0) as usize;
                            for x in bx0..=bx1 {
                                let lx = (x - chunk_x0) as usize;
                                depths[(lz << 4) | lx] += ch;
                            }
                        }
                    }
                    return ChunkOutput::Empty;
                }
                Some(m) => {
                    if let Some(YSliceFill::Uniform(first_id)) = m.y_slice_fill(by0, &mut y_cache) {
                        let mut all_same = true;
                        for y in (by0 + 1)..=by1 {
                            match m.y_slice_fill(y, &mut y_cache) {
                                Some(YSliceFill::Uniform(id)) if id == first_id => {}
                                _ => {
                                    all_same = false;
                                    break;
                                }
                            }
                        }
                        if all_same {
                            if let Some(depths) = col_depth.as_deref_mut() {
                                let ch = by1 - by0 + 1;
                                for z in bz0..=bz1 {
                                    let lz = (z - chunk_z0) as usize;
                                    for x in bx0..=bx1 {
                                        let lx = (x - chunk_x0) as usize;
                                        depths[(lz << 4) | lx] += ch;
                                    }
                                }
                            }
                            return if first_id == NO_BLOCK {
                                ChunkOutput::Empty
                            } else {
                                ChunkOutput::Uniform(first_id)
                            };
                        }
                    }
                }
            }
        }

        let mut cells = Box::new([NO_BLOCK; 4096]);
        let mut dynamic_blocks = Vec::new();
        let mut scatter = Vec::new();

        self.fill_interior_box_into_cells(
            chunk_x0,
            chunk_y0,
            chunk_z0,
            bx0,
            bx1,
            by0,
            by1,
            bz0,
            bz1,
            known_interior_exposed,
            col_depth,
            &mut cells,
            &mut y_cache,
            &mut dynamic_blocks,
            &mut scatter,
        );

        // If the entire full 16³ chunk ended up uniform (e.g. a non-dithered WorldY
        // band or layered interior where all cells fell through to the same block),
        // collapse it to `ChunkOutput::Uniform` to save memory and write in O(1)!
        if scatter.is_empty()
            && dynamic_blocks.is_empty()
            && bx0 == chunk_x0
            && bx1 == chunk_x0 + 15
            && by0 == chunk_y0
            && by1 == chunk_y0 + 15
            && bz0 == chunk_z0
            && bz1 == chunk_z0 + 15
        {
            let first = cells[0];
            if cells.iter().all(|&c| c == first) {
                return if first == NO_BLOCK {
                    ChunkOutput::Empty
                } else {
                    ChunkOutput::Uniform(first)
                };
            }
        }

        ChunkOutput::Cells {
            cells,
            dynamic_blocks,
            scatter,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_interior_box_into_cells(
        &self,
        chunk_x0: i32,
        chunk_y0: i32,
        chunk_z0: i32,
        bx0: i32,
        bx1: i32,
        by0: i32,
        by1: i32,
        bz0: i32,
        bz1: i32,
        known_interior_exposed: bool,
        mut col_depth: Option<&mut [i32; 256]>,
        cells: &mut [u32; 4096],
        y_cache: &mut YGradientCache,
        dynamic_blocks: &mut Vec<BlockState>,
        scatter: &mut Vec<(i32, i32, i32, u32)>,
    ) {
        let static_len = self.block_table.blocks.len() as u32;
        let run_scatter = !self.compiled_scatter.is_empty() && !known_interior_exposed;

        // If tracking column depth, compute the minimum depth entering this interior box
        // and check whether all surface-depth layers are provably unreachable!
        let effective_mat: Option<&CompiledMaterial> = if let Some(depths) = col_depth.as_deref() {
            let mut min_d = i32::MAX;
            for z in bz0..=bz1 {
                let lz = (z - chunk_z0) as usize;
                for x in bx0..=bx1 {
                    let lx = (x - chunk_x0) as usize;
                    min_d = min_d.min(depths[(lz << 4) | lx]);
                }
            }
            self.compiled_material.simplify_for_min_depth(min_d)
        } else {
            Some(&self.compiled_material)
        };

        let Some(eff_mat) = effective_mat else {
            // All layers skipped and no default; only update depths!
            if let Some(depths) = col_depth.as_deref_mut() {
                let bh = by1 - by0 + 1;
                for z in bz0..=bz1 {
                    let lz = (z - chunk_z0) as usize;
                    for x in bx0..=bx1 {
                        let lx = (x - chunk_x0) as usize;
                        depths[(lz << 4) | lx] += bh;
                    }
                }
            }
            return;
        };

        // Ultra-fast path for Y-only materials (both uniform and 4×4 Bayer dithered
        // WorldY gradients/ramps), including deep-interior layered materials whose
        // surface layers simplified away!
        if !run_scatter && eff_mat.y_slice_fill(by0, y_cache).is_some() {
            let rx0 = (bx0 - chunk_x0) as usize;
            let rx1 = (bx1 - chunk_x0) as usize;
            for y in by0..=by1 {
                let ly = (y - chunk_y0) as usize;
                match eff_mat
                    .y_slice_fill(y, y_cache)
                    .expect("y_slice_fill checked above")
                {
                    YSliceFill::Uniform(id) => {
                        if id != NO_BLOCK {
                            for z in bz0..=bz1 {
                                let lz = (z - chunk_z0) as usize;
                                let base = (ly << 8) | (lz << 4);
                                cells[base + rx0..=base + rx1].fill(id);
                            }
                        }
                    }
                    YSliceFill::Bayer4x4(tile) => {
                        for z in bz0..=bz1 {
                            let lz = (z - chunk_z0) as usize;
                            let row4 = tile[(z & 3) as usize];
                            let base = (ly << 8) | (lz << 4);
                            for rx in rx0..=rx1 {
                                let wx = chunk_x0 + rx as i32;
                                let id = row4[(wx & 3) as usize];
                                if id != NO_BLOCK {
                                    cells[base | rx] = id;
                                }
                            }
                        }
                    }
                }
            }
            if let Some(depths) = col_depth.as_deref_mut() {
                let bh = by1 - by0 + 1;
                for z in bz0..=bz1 {
                    let lz = (z - chunk_z0) as usize;
                    for x in bx0..=bx1 {
                        let lx = (x - chunk_x0) as usize;
                        depths[(lz << 4) | lx] += bh;
                    }
                }
            }
            return;
        }

        let y_iter_desc = col_depth.is_some();
        let h = (by1 - by0 + 1) as usize;
        for yi in 0..h {
            let y = if y_iter_desc {
                by1 - yi as i32
            } else {
                by0 + yi as i32
            };
            let ly = (y - chunk_y0) as usize;
            for z in bz0..=bz1 {
                let lz = (z - chunk_z0) as usize;
                let row_base = (ly << 8) | (lz << 4);
                for x in bx0..=bx1 {
                    let lx = (x - chunk_x0) as usize;
                    let depth_below_surface = if let Some(depths) = col_depth.as_deref_mut() {
                        let slot = &mut depths[(lz << 4) | lx];
                        let d = *slot;
                        *slot = d + 1;
                        d
                    } else {
                        0
                    };
                    let mut ctx = LazyVoxelContext::new(
                        x,
                        y,
                        z,
                        0.0,
                        depth_below_surface,
                        0,
                        0,
                        0.0,
                        &[],
                        &self.geometry_compiled,
                        known_interior_exposed,
                    );
                    let placed_id = eval_compiled_material(
                        &self.compiled_material,
                        &mut ctx,
                        y_cache,
                        static_len,
                        dynamic_blocks,
                    );
                    if placed_id != NO_BLOCK {
                        cells[row_base | lx] = placed_id;
                    }
                    if run_scatter {
                        self.eval_scatter_for_voxel(
                            &mut ctx,
                            placed_id,
                            static_len,
                            dynamic_blocks,
                            scatter,
                        );
                    }
                }
            }
        }
    }

    /// The graph reduced to what matters for voxels `min..=max`, if that is less.
    fn specialized_to(&self, min: [i32; 3], max: [i32; 3]) -> Option<CompiledGraph> {
        let center = |v: i32| v as f32 + 0.5;
        self.graph
            .specialized(Interval3::from_box(min.map(center), max.map(center)))
    }

    /// Evaluate an entire vertical `16×16` column of chunks from top (`cy1`) to
    /// bottom (`cy0`) in a single pass, maintaining exact `depth_below_surface`.
    fn eval_depth_column_16(
        &self,
        grid_origin: (i32, i32, i32),
        cx: i32,
        cz: i32,
        cy0: i32,
        cy1: i32,
        bounds: SampleBounds,
    ) -> Vec<(i32, ChunkOutput)> {
        let (x0, z0) = (grid_origin.0 + cx * CHUNK_SIZE, grid_origin.2 + cz * CHUNK_SIZE);
        let column_graph = self.specialized_to(
            [x0, bounds.min[1], z0],
            [x0 + CHUNK_SIZE - 1, bounds.max[1], z0 + CHUNK_SIZE - 1],
        );
        let graph = column_graph.as_ref().unwrap_or(&self.graph);
        let mut depths = [0i32; 256];
        let mut out = Vec::new();
        for cy in (cy0..=cy1).rev() {
            let chunk_out =
                self.eval_chunk_16(graph, grid_origin, cx, cy, cz, bounds, Some(&mut depths));
            if !matches!(chunk_out, ChunkOutput::Empty) {
                out.push((cy, chunk_out));
            }
        }
        out
    }

    #[inline]
    fn is_padded_box_non_positive(
        &self,
        bx0: i32,
        bx1: i32,
        by0: i32,
        by1: i32,
        bz0: i32,
        bz1: i32,
    ) -> bool {
        let padded = Interval3::from_box(
            [bx0 as f32 - 0.5, by0 as f32 - 0.5, bz0 as f32 - 0.5],
            [bx1 as f32 + 1.5, by1 as f32 + 1.5, bz1 as f32 + 1.5],
        );
        self.graph.eval_interval(0, padded).non_positive()
    }

    #[inline]
    fn eval_scatter_for_voxel(
        &self,
        ctx: &mut LazyVoxelContext<'_>,
        placed_id: u32,
        static_len: u32,
        dynamic_blocks: &[BlockState],
        scatter: &mut Vec<(i32, i32, i32, u32)>,
    ) {
        let exposed = ctx.exposed_faces();
        if exposed == 0 {
            return;
        }
        let placed_name: Option<&str> = if placed_id == NO_BLOCK {
            None
        } else if placed_id < static_len {
            Some(self.block_table.blocks[placed_id as usize].get_name())
        } else {
            Some(dynamic_blocks[(placed_id - static_len) as usize].get_name())
        };

        for rule in &self.compiled_scatter {
            if (exposed & rule.face.mask()) == 0 || rule.density <= 0.0 {
                continue;
            }
            if let Some(ref on) = rule.on_block {
                match placed_name {
                    Some(name) if name.starts_with(on.as_str()) => {}
                    _ => continue,
                }
            }
            if !eval_compiled_condition(&rule.condition, ctx) {
                continue;
            }
            let (x, y, z) = (ctx.x, ctx.y, ctx.z);
            if hash01_3(x, y, z, rule.seed) < rule.density {
                let block_id = rule.pick_block_id(x, y, z);
                let dir = rule.face.offset();
                let h = rule.pick_height(x, y, z);
                for step in 1..=h as i32 {
                    let Some(sx) = x.checked_add(dir[0] * step) else {
                        break;
                    };
                    let Some(sy) = y.checked_add(dir[1] * step) else {
                        break;
                    };
                    let Some(sz) = z.checked_add(dir[2] * step) else {
                        break;
                    };
                    // Stop multi-block scatter if it hits another solid surface
                    if step > 1
                        && self.geometry_compiled.eval(
                            sx as f32 + 0.5,
                            sy as f32 + 0.5,
                            sz as f32 + 0.5,
                        ) <= 0.0
                    {
                        break;
                    }
                    scatter.push((sx, sy, sz, block_id));
                }
                break; // first matching scatter rule wins per exposed voxel
            }
        }
    }
}

#[inline]
fn div_floor_16(v: i32) -> i32 {
    v >> 4
}

enum ChunkOutput {
    Empty,
    Uniform(u32),
    Cells {
        cells: Box<[u32; 4096]>,
        dynamic_blocks: Vec<BlockState>,
        scatter: Vec<(i32, i32, i32, u32)>,
    },
}
