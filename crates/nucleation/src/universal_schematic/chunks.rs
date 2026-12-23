use super::{AllPalettes, ChunkIndices, ChunkLoadingStrategy, UniversalSchematic};
use crate::block_position::BlockPosition;
use crate::chunk::Chunk;
use crate::region::Region;
use rand::SeedableRng;
use std::collections::HashMap;

impl UniversalSchematic {
    pub fn split_into_chunks(
        &self,
        chunk_width: i32,
        chunk_height: i32,
        chunk_length: i32,
    ) -> Vec<Chunk> {
        use std::collections::HashMap;
        let mut chunk_map: HashMap<(i32, i32, i32), Vec<BlockPosition>> = HashMap::new();

        // Helper function to get chunk coordinate
        let get_chunk_coord = |pos: i32, chunk_size: i32| -> i32 {
            let offset = if pos < 0 { chunk_size - 1 } else { 0 };
            (pos - offset) / chunk_size
        };

        // Process default region - skip air blocks for consistency with split_into_chunks_indices
        for ((x, y, z), palette_index) in self.default_region.content_cells() {
            if palette_index == 0 {
                continue; // Skip air blocks
            }
            let chunk_x = get_chunk_coord(x, chunk_width);
            let chunk_y = get_chunk_coord(y, chunk_height);
            let chunk_z = get_chunk_coord(z, chunk_length);
            let chunk_key = (chunk_x, chunk_y, chunk_z);

            chunk_map
                .entry(chunk_key)
                .or_default()
                .push(BlockPosition { x, y, z });
        }

        // Process other regions - skip air blocks for consistency with split_into_chunks_indices
        for region in self.other_regions.values() {
            for ((x, y, z), palette_index) in region.content_cells() {
                if palette_index == 0 {
                    continue; // Skip air blocks
                }
                let chunk_x = get_chunk_coord(x, chunk_width);
                let chunk_y = get_chunk_coord(y, chunk_height);
                let chunk_z = get_chunk_coord(z, chunk_length);
                let chunk_key = (chunk_x, chunk_y, chunk_z);

                chunk_map
                    .entry(chunk_key)
                    .or_default()
                    .push(BlockPosition { x, y, z });
            }
        }

        chunk_map
            .into_iter()
            .map(|((chunk_x, chunk_y, chunk_z), positions)| Chunk {
                chunk_x,
                chunk_y,
                chunk_z,
                positions,
            })
            .collect()
    }


    pub fn iter_chunks_indices(
        &self,
        chunk_width: i32,
        chunk_height: i32,
        chunk_length: i32,
        strategy: Option<ChunkLoadingStrategy>,
    ) -> impl Iterator<Item = ChunkIndices> + '_ {
        let chunks = self.split_into_chunks_indices(chunk_width, chunk_height, chunk_length);

        // Apply sorting based on strategy (same logic as before)
        let mut ordered_chunks = chunks;
        if let Some(strategy) = strategy {
            match strategy {
                ChunkLoadingStrategy::Default => {
                    // Default order - no sorting needed
                }
                ChunkLoadingStrategy::DistanceToCamera(cam_x, cam_y, cam_z) => {
                    ordered_chunks.sort_by(|a, b| {
                        let a_center_x = (a.chunk_x * chunk_width) + (chunk_width / 2);
                        let a_center_y = (a.chunk_y * chunk_height) + (chunk_height / 2);
                        let a_center_z = (a.chunk_z * chunk_length) + (chunk_length / 2);

                        let b_center_x = (b.chunk_x * chunk_width) + (chunk_width / 2);
                        let b_center_y = (b.chunk_y * chunk_height) + (chunk_height / 2);
                        let b_center_z = (b.chunk_z * chunk_length) + (chunk_length / 2);

                        let a_dist = (a_center_x as f32 - cam_x).powi(2)
                            + (a_center_y as f32 - cam_y).powi(2)
                            + (a_center_z as f32 - cam_z).powi(2);

                        let b_dist = (b_center_x as f32 - cam_x).powi(2)
                            + (b_center_y as f32 - cam_y).powi(2)
                            + (b_center_z as f32 - cam_z).powi(2);

                        a_dist
                            .partial_cmp(&b_dist)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                }
                ChunkLoadingStrategy::TopDown => {
                    ordered_chunks.sort_by(|a, b| b.chunk_y.cmp(&a.chunk_y));
                }
                ChunkLoadingStrategy::BottomUp => {
                    ordered_chunks.sort_by(|a, b| a.chunk_y.cmp(&b.chunk_y));
                }
                ChunkLoadingStrategy::CenterOutward => {
                    let (width, height, depth) = self.get_dimensions();
                    let center_x = (width / 2) / chunk_width;
                    let center_y = (height / 2) / chunk_height;
                    let center_z = (depth / 2) / chunk_length;

                    ordered_chunks.sort_by(|a, b| {
                        let a_dist = (a.chunk_x - center_x).pow(2)
                            + (a.chunk_y - center_y).pow(2)
                            + (a.chunk_z - center_z).pow(2);

                        let b_dist = (b.chunk_x - center_x).pow(2)
                            + (b.chunk_y - center_y).pow(2)
                            + (b.chunk_z - center_z).pow(2);

                        a_dist.cmp(&b_dist)
                    });
                }
                ChunkLoadingStrategy::Random => {
                    use std::collections::hash_map::DefaultHasher;
                    use std::hash::{Hash, Hasher};

                    let mut hasher = DefaultHasher::new();
                    if let Some(name) = &self.metadata.name {
                        name.hash(&mut hasher);
                    } else {
                        "Default".hash(&mut hasher);
                    }
                    let seed = hasher.finish();

                    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
                    use rand::seq::SliceRandom;
                    ordered_chunks.shuffle(&mut rng);
                }
            }
        }

        ordered_chunks.into_iter()
    }


    fn split_into_chunks_indices(
        &self,
        chunk_width: i32,
        chunk_height: i32,
        chunk_length: i32,
    ) -> Vec<ChunkIndices> {
        use std::collections::HashMap;
        let mut chunk_map: HashMap<(i32, i32, i32), Vec<(BlockPosition, usize)>> = HashMap::new();

        // Helper function to get chunk coordinate
        let get_chunk_coord = |pos: i32, chunk_size: i32| -> i32 {
            let offset = if pos < 0 { chunk_size - 1 } else { 0 };
            (pos - offset) / chunk_size
        };

        // Process default region
        for ((x, y, z), palette_index) in self.default_region.content_cells() {
            if palette_index == 0 {
                continue; // Skip air blocks
            }
            let chunk_x = get_chunk_coord(x, chunk_width);
            let chunk_y = get_chunk_coord(y, chunk_height);
            let chunk_z = get_chunk_coord(z, chunk_length);
            let chunk_key = (chunk_x, chunk_y, chunk_z);

            chunk_map
                .entry(chunk_key)
                .or_default()
                .push((BlockPosition { x, y, z }, palette_index as usize));
        }

        // Process other regions
        for region in self.other_regions.values() {
            for ((x, y, z), palette_index) in region.content_cells() {
                if palette_index == 0 {
                    continue; // Skip air blocks
                }
                let chunk_x = get_chunk_coord(x, chunk_width);
                let chunk_y = get_chunk_coord(y, chunk_height);
                let chunk_z = get_chunk_coord(z, chunk_length);
                let chunk_key = (chunk_x, chunk_y, chunk_z);

                chunk_map
                    .entry(chunk_key)
                    .or_default()
                    .push((BlockPosition { x, y, z }, palette_index as usize));
            }
        }

        chunk_map
            .into_iter()
            .map(|((chunk_x, chunk_y, chunk_z), blocks)| ChunkIndices {
                chunk_x,
                chunk_y,
                chunk_z,
                blocks,
            })
            .collect()
    }


    pub fn get_all_palettes(&self) -> AllPalettes {
        let mut all_palettes = AllPalettes {
            default_palette: self.default_region.palette.clone(),
            region_palettes: HashMap::new(),
        };

        for (region_name, region) in &self.other_regions {
            all_palettes
                .region_palettes
                .insert(region_name.clone(), region.palette.clone());
        }

        all_palettes
    }


    pub fn get_chunk_blocks_indices(
        &self,
        offset_x: i32,
        offset_y: i32,
        offset_z: i32,
        width: i32,
        height: i32,
        length: i32,
    ) -> Vec<(BlockPosition, usize)> {
        let mut blocks = Vec::with_capacity((width * height * length) as usize);

        // Helper to process a region
        let mut process_region = |region: &Region| {
            let region_bbox = region.get_bounding_box();

            // Calculate intersection between chunk and region
            // Note: region_bbox.max is INCLUSIVE, but Rust ranges are EXCLUSIVE on the end
            // So we need +1 to include blocks at the maximum boundary
            let start_x = std::cmp::max(offset_x, region_bbox.min.0);
            let end_x = std::cmp::min(offset_x + width, region_bbox.max.0 + 1);

            let start_y = std::cmp::max(offset_y, region_bbox.min.1);
            let end_y = std::cmp::min(offset_y + height, region_bbox.max.1 + 1);

            let start_z = std::cmp::max(offset_z, region_bbox.min.2);
            let end_z = std::cmp::min(offset_z + length, region_bbox.max.2 + 1);

            // Find air index for this region to correctly skip air blocks
            let air_index = region
                .palette
                .iter()
                .position(|b| b.name == "minecraft:air");

            // If there is an intersection volume
            if start_x < end_x && start_y < end_y && start_z < end_z {
                for y in start_y..end_y {
                    for z in start_z..end_z {
                        for x in start_x..end_x {
                            if let Some(palette_index) = region.get_block_index(x, y, z) {
                                // Skip if it matches the air index
                                let is_air = match air_index {
                                    Some(idx) => palette_index as usize == idx,
                                    None => false, // If no air in palette, assume no blocks are air
                                };

                                if !is_air {
                                    blocks.push((BlockPosition { x, y, z }, palette_index as usize));
                                }
                            }
                        }
                    }
                }
            }
        };

        // Check default region
        process_region(&self.default_region);

        // Check other regions
        for region in self.other_regions.values() {
            process_region(region);
        }

        blocks
    }


    pub fn iter_chunks(
        &self,
        chunk_width: i32,
        chunk_height: i32,
        chunk_length: i32,
        strategy: Option<ChunkLoadingStrategy>,
    ) -> impl Iterator<Item = Chunk> + '_ {
        let chunks = self.split_into_chunks(chunk_width, chunk_height, chunk_length);

        // Apply sorting based on strategy
        let mut ordered_chunks = chunks;
        if let Some(strategy) = strategy {
            match strategy {
                ChunkLoadingStrategy::Default => {
                    // Default order - no sorting needed
                }
                ChunkLoadingStrategy::DistanceToCamera(cam_x, cam_y, cam_z) => {
                    // Sort by distance to camera
                    ordered_chunks.sort_by(|a, b| {
                        let a_center_x = (a.chunk_x * chunk_width) + (chunk_width / 2);
                        let a_center_y = (a.chunk_y * chunk_height) + (chunk_height / 2);
                        let a_center_z = (a.chunk_z * chunk_length) + (chunk_length / 2);

                        let b_center_x = (b.chunk_x * chunk_width) + (chunk_width / 2);
                        let b_center_y = (b.chunk_y * chunk_height) + (chunk_height / 2);
                        let b_center_z = (b.chunk_z * chunk_length) + (chunk_length / 2);

                        let a_dist = (a_center_x as f32 - cam_x).powi(2)
                            + (a_center_y as f32 - cam_y).powi(2)
                            + (a_center_z as f32 - cam_z).powi(2);

                        let b_dist = (b_center_x as f32 - cam_x).powi(2)
                            + (b_center_y as f32 - cam_y).powi(2)
                            + (b_center_z as f32 - cam_z).powi(2);

                        // Sort by ascending distance (closest first)
                        a_dist
                            .partial_cmp(&b_dist)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                }
                ChunkLoadingStrategy::TopDown => {
                    // Sort by y-coordinate, highest first
                    ordered_chunks.sort_by(|a, b| b.chunk_y.cmp(&a.chunk_y));
                }
                ChunkLoadingStrategy::BottomUp => {
                    // Sort by y-coordinate, lowest first
                    ordered_chunks.sort_by(|a, b| a.chunk_y.cmp(&b.chunk_y));
                }
                ChunkLoadingStrategy::CenterOutward => {
                    // Calculate schematic center in chunk coordinates
                    let (width, height, depth) = self.get_dimensions();
                    let center_x = (width / 2) / chunk_width;
                    let center_y = (height / 2) / chunk_height;
                    let center_z = (depth / 2) / chunk_length;

                    // Sort by distance from center
                    ordered_chunks.sort_by(|a, b| {
                        let a_dist = (a.chunk_x - center_x).pow(2)
                            + (a.chunk_y - center_y).pow(2)
                            + (a.chunk_z - center_z).pow(2);

                        let b_dist = (b.chunk_x - center_x).pow(2)
                            + (b.chunk_y - center_y).pow(2)
                            + (b.chunk_z - center_z).pow(2);

                        a_dist.cmp(&b_dist)
                    });
                }
                ChunkLoadingStrategy::Random => {
                    // Shuffle the chunks using a deterministic seed
                    use std::collections::hash_map::DefaultHasher;
                    use std::hash::{Hash, Hasher};

                    let mut hasher = DefaultHasher::new();
                    if let Some(name) = &self.metadata.name {
                        name.hash(&mut hasher);
                    } else {
                        "Default".hash(&mut hasher);
                    }
                    let seed = hasher.finish();

                    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
                    use rand::seq::SliceRandom;
                    ordered_chunks.shuffle(&mut rng);
                }
            }
        }

        // Process each chunk like in the original implementation
        ordered_chunks.into_iter().map(move |chunk| {
            let positions = chunk.positions;
            let blocks = positions
                .into_iter()
                .filter_map(|pos| {
                    self.get_block(pos.x, pos.y, pos.z)
                        .map(|block| (pos, block))
                })
                .collect::<Vec<_>>();

            Chunk {
                chunk_x: chunk.chunk_x,
                chunk_y: chunk.chunk_y,
                chunk_z: chunk.chunk_z,
                positions: blocks.iter().map(|(pos, _)| *pos).collect(),
            }
        })
    }


    // Keep the original method for backward compatibility
    pub fn iter_chunks_original(
        &self,
        chunk_width: i32,
        chunk_height: i32,
        chunk_length: i32,
    ) -> impl Iterator<Item = Chunk> + '_ {
        self.iter_chunks(chunk_width, chunk_height, chunk_length, None)
    }

}
