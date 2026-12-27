use super::{is_opaque, SimpleBlockMapping, UniversalSchematic};
use crate::block_entity::BlockEntity;
use crate::block_position::BlockPosition;
use crate::bounding_box::BoundingBox;
use crate::building::{Shape, Sphere};
use crate::region::Region;
use crate::BlockState;
use smol_str::SmolStr;
use std::collections::HashMap;

impl UniversalSchematic {
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, block: &BlockState) -> bool {
        // Check if the default region is empty and needs repositioning
        // Optimization: Only check if region is small (1x1x1), otherwise assume it's initialized
        self.default_region.recenter_if_empty_unit((x, y, z));

        self.default_region.set_block(x, y, z, block)
    }


    pub fn set_block_str(&mut self, x: i32, y: i32, z: i32, block_name: &str) -> bool {
        self.try_set_block_str(x, y, z, block_name).unwrap_or(false)
    }


    /// Fallible string-based block placement for language adapters and callers
    /// that need parser errors instead of the boolean convenience fallback.
    pub fn try_set_block_str(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        block_name: &str,
    ) -> Result<bool, String> {
        // Any delimiter routes through the strict parser, including unmatched
        // closing delimiters that must fail instead of becoming part of an id.
        if block_name
            .bytes()
            .any(|c| matches!(c, b'[' | b']' | b'{' | b'}'))
        {
            self.set_block_from_string(x, y, z, block_name)
        } else {
            // Plain ids need neither BlockState parsing nor an owned clone on
            // every call. Resolve the region palette directly, then use the
            // indexed write path. This is the dominant Python `set_block`
            // workload and keeps complex property/NBT strings on the strict
            // parser above.
            self.default_region.recenter_if_empty_unit((x, y, z));
            if !self.default_region.is_in_region(x, y, z) {
                self.default_region.expand_to_fit(x, y, z);
            }
            let palette_index = self
                .default_region
                .get_or_insert_palette_by_name(block_name);
            self.default_region
                .set_block_at_index_unchecked(palette_index, x, y, z);
            if !self.default_region.block_entities.is_empty() {
                self.default_region.block_entities.discard(&(x, y, z));
            }
            Ok(true)
        }
    }


    pub fn set_block_in_region(
        &mut self,
        region_name: &str,
        x: i32,
        y: i32,
        z: i32,
        block: &BlockState,
    ) -> bool {
        if region_name == self.default_region_name {
            self.default_region.recenter_if_empty_unit((x, y, z));
            self.default_region.set_block(x, y, z, block)
        } else {
            let region = self.named_region_mut(region_name, (x, y, z));
            region.recenter_if_empty_unit((x, y, z));
            region.set_block(x, y, z, block)
        }
    }


    /// Ensure the default region covers the given bounds.
    pub fn ensure_bounds(&mut self, min: (i32, i32, i32), max: (i32, i32, i32)) {
        let region = &self.default_region;
        let (width, height, length) = BoundingBox::new(min, max).extents();
        // A region built from a size cannot span more than `i32::MAX` cells.
        let sizable = width.max(height).max(length) <= i64::from(i32::MAX);
        if sizable
            && region.is_empty()
            && region.entities.is_empty()
            && region.block_entities.is_empty()
        {
            // Nothing to keep: allocate exactly the requested bounds.
            let cells = |extent: i64| extent.max(1) as i32;
            let size = (cells(width), cells(height), cells(length));
            self.default_region = Region::new(self.default_region_name.clone(), min, size);
        } else {
            self.default_region.ensure_bounds(min, max);
        }
    }


    /// [`Self::try_fill_cuboid_str`] for callers that need no parse error:
    /// `false` means `block_name` is malformed and nothing was filled.
    pub fn fill_cuboid_str(
        &mut self,
        p1: (i32, i32, i32),
        p2: (i32, i32, i32),
        block_name: &str,
    ) -> bool {
        self.try_fill_cuboid_str(p1, p2, block_name).is_ok()
    }


    /// Fill the cuboid between two corners, both included, with a block string:
    /// an id with optional `[properties]` and `{nbt}`, read as
    /// [`Self::set_block_from_string`] reads it. Uses the region's contiguous
    /// row layout: unlike the generic shape/brush engine, this performs one
    /// palette lookup and one bounds expansion for the complete operation.
    pub fn try_fill_cuboid_str(
        &mut self,
        p1: (i32, i32, i32),
        p2: (i32, i32, i32),
        block_name: &str,
    ) -> Result<(), String> {
        // Parse first: a malformed string must leave the schematic alone.
        let (state, nbt) =
            Self::cached_block_string(&mut self.block_string_cache, block_name)?.clone();
        let min = (p1.0.min(p2.0), p1.1.min(p2.1), p1.2.min(p2.2));
        let max = (p1.0.max(p2.0), p1.1.max(p2.1), p1.2.max(p2.2));
        self.ensure_bounds(min, max);
        let region = &mut self.default_region;
        let palette_index = region.get_or_insert_palette_by_state(&state);
        region.fill_uniform(min, max, palette_index);
        // As with single placement, the old block's entity goes with it.
        if !region.block_entities.is_empty() {
            let filled = BoundingBox::new(min, max);
            region.block_entities.retain(|at, _| !filled.contains(at));
        }
        if let Some(nbt) = nbt {
            for y in min.1..=max.1 {
                for z in min.2..=max.2 {
                    for x in min.0..=max.0 {
                        region.block_entities.set(
                            (x, y, z),
                            BlockEntity {
                                id: state.name.clone(),
                                position: (x, y, z),
                                nbt: std::sync::Arc::clone(&nbt),
                            },
                        );
                    }
                }
            }
        }
        Ok(())
    }


    /// Fill a sphere with a block string, read as
    /// [`Self::try_fill_cuboid_str`] reads it.
    pub fn try_fill_sphere_str(
        &mut self,
        center: (i32, i32, i32),
        radius: f64,
        block_name: &str,
    ) -> Result<(), String> {
        Self::cached_block_string(&mut self.block_string_cache, block_name)?;
        let sphere = Sphere::new(center, radius);
        let (x0, y0, z0, x1, y1, z1) = sphere.bounds();
        self.ensure_bounds((x0, y0, z0), (x1, y1, z1));
        self.set_blocks_from_string(&sphere.points(), block_name)?;
        Ok(())
    }


    pub fn get_palette_from_region(&self, region_name: &str) -> Option<Vec<BlockState>> {
        if region_name == self.default_region_name {
            Some(self.default_region.get_palette())
        } else {
            self.other_regions
                .get(region_name)
                .map(|region| region.get_palette())
        }
    }


    pub fn get_default_region_palette(&self) -> Vec<BlockState> {
        let default_region_name = self.default_region_name.clone();
        self.get_palette_from_region(&default_region_name)
            .unwrap_or_default()
    }


    pub fn try_set_block_in_region_str(
        &mut self,
        region_name: &str,
        x: i32,
        y: i32,
        z: i32,
        block_name: &str,
    ) -> Result<bool, String> {
        if region_name.is_empty() {
            return Err("Region name cannot be empty".to_string());
        }

        if region_name == self.default_region_name {
            return self.try_set_block_str(x, y, z, block_name);
        }

        if !block_name
            .bytes()
            .any(|c| matches!(c, b'[' | b']' | b'{' | b'}'))
        {
            let region = if let Some(region) = self.other_regions.get_mut(region_name) {
                region
            } else {
                self.other_regions
                    .entry(region_name.to_string())
                    .or_insert_with(|| Region::new(region_name.to_string(), (x, y, z), (1, 1, 1)))
            };
            region.recenter_if_empty_unit((x, y, z));
            if !region.is_in_region(x, y, z) {
                region.expand_to_fit(x, y, z);
            }
            let palette_index = region.get_or_insert_palette_by_name(block_name);
            region.set_block_at_index_unchecked(palette_index, x, y, z);
            if !region.block_entities.is_empty() {
                region.block_entities.discard(&(x, y, z));
            }
            return Ok(true);
        }

        if let Some((state, nbt)) = self.block_string_cache.get(block_name) {
            if let Some(region) = self.other_regions.get_mut(region_name) {
                return Ok(Self::write_parsed_block(region, (x, y, z), state, nbt));
            }
        }
        let (state, nbt) = Self::cached_block_string(&mut self.block_string_cache, block_name)?;
        let region = self
            .other_regions
            .entry(region_name.to_string())
            .or_insert_with(|| Region::new(region_name.to_string(), (x, y, z), (1, 1, 1)));
        Ok(Self::write_parsed_block(region, (x, y, z), state, nbt))
    }


    pub fn set_block_in_region_str(
        &mut self,
        region_name: &str,
        x: i32,
        y: i32,
        z: i32,
        block_name: &str,
    ) -> bool {
        self.try_set_block_in_region_str(region_name, x, y, z, block_name)
            .unwrap_or(false)
    }


    pub fn from_layers(
        name: String,
        block_mappings: &[(&'static char, SimpleBlockMapping)],
        layers: &str,
    ) -> Self {
        let mut schematic = UniversalSchematic::new(name);
        let full_mappings = Self::convert_to_full_mappings(block_mappings);

        let layers: Vec<&str> = layers
            .split("\n\n")
            .map(|layer| layer.trim())
            .filter(|layer| !layer.is_empty())
            .collect();

        for (y, layer) in layers.iter().enumerate() {
            let rows: Vec<&str> = layer
                .lines()
                .map(|row| row.trim())
                .filter(|row| !row.is_empty())
                .collect();

            for (z, row) in rows.iter().enumerate() {
                for (x, c) in row.chars().enumerate() {
                    if let Some(block_state) = full_mappings.get(&c) {
                        schematic.set_block(x as i32, y as i32, z as i32, block_state);
                    } else if c != ' ' {
                        println!(
                            "Warning: Unknown character '{}' at position ({}, {}, {})",
                            c, x, y, z
                        );
                    }
                }
            }
        }

        schematic
    }


    fn convert_to_full_mappings(
        simple_mappings: &[(&'static char, SimpleBlockMapping)],
    ) -> HashMap<char, BlockState> {
        simple_mappings
            .iter()
            .map(|(&c, (name, props))| {
                let block_state = BlockState::new(format!("minecraft:{}", name)).with_properties(
                    props
                        .iter()
                        .map(|&(k, v)| (SmolStr::from(k), SmolStr::from(v)))
                        .collect(),
                );
                (c, block_state)
            })
            .collect()
    }


    /// The block at a cell, resolving the region stack.
    ///
    /// Precedence: the default region masks the named regions wherever it
    /// claims the cell (including with AIR — see the `main_air_masks` case in
    /// `overlapping_named_regions_have_stable_lexicographic_precedence`), then
    /// named regions in stable lexicographic order.
    ///
    /// The masking volume is [`Region::get_tight_bounds`] — the extent of the
    /// blocks a region actually holds — NOT [`Region::get_bounding_box`], which
    /// reports the ALLOCATED envelope (a 10x18x6 schematic built with
    /// `set_block_from_string` reports `(0,0,0)..(10,65,65)`). A region also
    /// densely materializes air (`Some(air)` for every in-bounds cell it was
    /// never written to), so masking on the allocated envelope hid a
    /// composite's named `inst:*` / `bus:*` layers behind phantom air that
    /// `iter_blocks` and the export path could both see — see
    /// `tests/design_layer_precedence.rs`. Tight bounds keep the intentional
    /// `main_air_masks` contract (air BETWEEN two of the region's own blocks is
    /// inside its tight bounds and does still mask) while dropping the phantom.
    /// Two separate questions, and conflating them was the bug: WHO MASKS WHOM
    /// (tight bounds) versus WHAT AN UNCLAIMED IN-BOUNDS CELL READS AS (the
    /// allocated envelope, where a region answers `Some(air)`).
    ///
    /// Pass 1 resolves precedence over the cells regions actually hold. Only if
    /// nobody holds the cell does pass 2 fall back to the dense-air answer, so
    /// `get_block` still reports `Some(air)` inside a region's storage — the
    /// contract `formats::litematic` and `schematic_builder` depend on — without
    /// that phantom air masking the layer underneath.
    pub fn get_block(&self, x: i32, y: i32, z: i32) -> Option<&BlockState> {
        // Pass 1: real content, in precedence order.
        if Self::region_holds(&self.default_region, (x, y, z)) {
            if let Some(b) = self.default_region.get_block(x, y, z) {
                return Some(b);
            }
        }
        for region in Self::sorted_named_regions(self) {
            if Self::region_holds(region, (x, y, z)) {
                if let Some(b) = region.get_block(x, y, z) {
                    return Some(b);
                }
            }
        }
        // Pass 2: nobody holds this cell. Report it as the owning storage sees
        // it, which for a region that has allocated the cell is `Some(air)`.
        if self.default_region.get_bounding_box().contains((x, y, z)) {
            if let Some(b) = self.default_region.get_block(x, y, z) {
                return Some(b);
            }
        }
        for region in Self::sorted_named_regions(self) {
            if region.get_bounding_box().contains((x, y, z)) {
                if let Some(b) = region.get_block(x, y, z) {
                    return Some(b);
                }
            }
        }
        None
    }


    pub fn get_blocks(&self) -> Vec<BlockState> {
        let mut blocks: Vec<BlockState> = Vec::new();

        // Add blocks from default region
        let regions = std::iter::once(&self.default_region).chain(Self::sorted_named_regions(self));
        for region in regions {
            for (_, _, _, cells) in region.bounded_rows() {
                blocks.extend(cells.iter().map(|&i| region.palette[i as usize].clone()));
            }
        }
        blocks
    }


    pub fn get_block_from_region(
        &self,
        region_name: &str,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<&BlockState> {
        if region_name == self.default_region_name {
            self.default_region.get_block(x, y, z)
        } else {
            self.other_regions
                .get(region_name)
                .and_then(|region| region.get_block(x, y, z))
        }
    }


    /// Read a block from exactly one region, without composite overlap lookup.
    pub fn get_block_in_region(
        &self,
        region_name: &str,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<&BlockState> {
        self.get_block_from_region(region_name, x, y, z)
    }


    /// Read a block-state string from exactly one region.
    pub fn get_block_string_in_region(
        &self,
        region_name: &str,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<String> {
        self.get_block_in_region(region_name, x, y, z)
            .map(ToString::to_string)
    }


    pub fn get_dimensions(&self) -> (i32, i32, i32) {
        let bounding_box = self.get_bounding_box();
        bounding_box.get_dimensions()
    }


    /// Get the tight bounding box (actual min/max coordinates of placed non-air blocks)
    /// This only considers the default region. Returns None if no non-air blocks exist.
    pub fn get_tight_bounds(&self) -> Option<BoundingBox> {
        self.default_region.get_tight_bounds()
    }


    /// Get the bounding box covering all content (non-air blocks, entities,
    /// block entities) across every region. This is what exporters use so
    /// that Litematica (and other formats) keep entities/block entities that
    /// sit outside the block bounds.
    pub fn get_content_bounds(&self) -> Option<BoundingBox> {
        let mut result = self.default_region.get_content_bounds();
        for region in self.other_regions.values() {
            match (result.take(), region.get_content_bounds()) {
                (Some(a), Some(b)) => result = Some(a.union(&b)),
                (Some(a), None) => result = Some(a),
                (None, Some(b)) => result = Some(b),
                (None, None) => {}
            }
        }
        result
    }


    /// Get the tight dimensions (width, height, length) of actual block content
    /// Returns (0, 0, 0) if no non-air blocks have been placed yet
    pub fn get_tight_dimensions(&self) -> (i32, i32, i32) {
        self.default_region.get_tight_dimensions()
    }


    pub fn total_blocks(&self) -> i32 {
        let mut total = self.default_region.count_blocks() as i32;
        total += self
            .other_regions
            .values()
            .map(|r| r.count_blocks() as i32)
            .sum::<i32>();
        total
    }


    pub fn total_volume(&self) -> i32 {
        let mut total = self.default_region.volume() as i32;
        total += self
            .other_regions
            .values()
            .map(|r| r.volume() as i32)
            .sum::<i32>();
        total
    }


    pub fn count_block_types(&self) -> HashMap<BlockState, usize> {
        let mut block_counts = HashMap::new();

        // Count blocks in default region
        let default_block_counts = self.default_region.count_block_types();
        for (block, count) in default_block_counts {
            *block_counts.entry(block).or_insert(0) += count;
        }

        // Count blocks in other regions
        for region in self.other_regions.values() {
            let region_block_counts = region.count_block_types();
            for (block, count) in region_block_counts {
                *block_counts.entry(block).or_insert(0) += count;
            }
        }
        block_counts
    }


    pub fn fix_redstone_connectivity(&mut self) {
        let regions: Vec<String> = self.get_all_regions().keys().cloned().collect();
        for region_name in regions {
            self.fix_redstone_connectivity_for_region(&region_name);
        }
    }


    pub fn fix_redstone_connectivity_for_region(&mut self, region_name: &str) {
        let (min, max) = {
            let region = match self.get_region(region_name) {
                Some(r) => r,
                None => return,
            };
            let (width, height, length) = region.size;
            let (pos_x, pos_y, pos_z) = region.position;
            (
                (pos_x, pos_y, pos_z),
                (pos_x + width, pos_y + height, pos_z + length),
            )
        };

        for y in min.1..max.1 {
            for x in min.0..max.0 {
                for z in min.2..max.2 {
                    let block = match self.get_block_from_region(region_name, x, y, z) {
                        Some(b) if b.name == "minecraft:redstone_wire" => b.clone(),
                        _ => continue,
                    };

                    let mut new_block = block;
                    let open_above = !self
                        .get_block_from_region(region_name, x, y + 1, z)
                        .is_some_and(is_opaque);
                    let directions = [
                        ("north", "south", 0, -1),
                        ("south", "north", 0, 1),
                        ("east", "west", 1, 0),
                        ("west", "east", -1, 0),
                    ];
                    let mut sides = directions.map(|(dir, opposite, dx, dz)| {
                        let at = |dy| self.get_block_from_region(region_name, x + dx, y + dy, z + dz);
                        let dust = |dy| at(dy).is_some_and(|b| b.name == "minecraft:redstone_wire");
                        let neighbor = at(0);
                        let state = neighbor.and_then(BlockState::physics);
                        // Java tests the step up before the flat connection.
                        // A top slab supports dust but lacks a full side face.
                        if open_above && state.is_some_and(|p| p.wire_climb()) && dust(1) {
                            return if state.is_some_and(|p| p.sturdy(opposite)) {
                                "up"
                            } else {
                                "side"
                            };
                        }
                        if state.is_some_and(|p| p.wire_connects(dir))
                            || (state.map_or(neighbor.is_none(), |p| !p.redstone_conductor()) && dust(-1))
                        {
                            "side"
                        } else {
                            "none"
                        }
                    });
                    // Preserve isolated dots. A single connection extends
                    // straight through the wire on the opposite side.
                    if sides.iter().filter(|s| **s != "none").count() == 1 {
                        if let Some(index) = sides.iter().position(|s| *s != "none") {
                            sides[index ^ 1] = "side";
                        }
                    }
                    for ((dir, ..), side) in directions.into_iter().zip(sides) {
                        new_block.set_property(dir, side);
                    }

                    self.set_block_in_region(region_name, x, y, z, &new_block);
                }
            }
        }
    }


    /// Every cell inside each region's content bounds, default region first,
    /// then named regions by name.
    ///
    /// Cells outside a region's tight bounds are allocation padding and
    /// always air, so they are not visited; air inside the bounds is still
    /// yielded. Rows are walked as slices (x fastest, then z, then y), with
    /// no per-cell coordinate division.
    pub fn iter_blocks(&self) -> impl Iterator<Item = (BlockPosition, &BlockState)> {
        std::iter::once(&self.default_region)
            .chain(Self::sorted_named_regions(self))
            .flat_map(|region| {
                region
                    .content_cells()
                    .map(move |((x, y, z), index)| {
                        (BlockPosition { x, y, z }, &region.palette[index as usize])
                    })
            })
    }


    pub fn iter_blocks_indices(&self) -> impl Iterator<Item = (BlockPosition, usize)> + '_ {
        // Palette indices directly, skipping index 0 (air) to reduce data
        // transfer.
        std::iter::once(&self.default_region)
            .chain(Self::sorted_named_regions(self))
            .flat_map(|region| region.content_cells())
            .filter(|&(_, palette_index)| palette_index != 0)
            .map(|((x, y, z), palette_index)| (BlockPosition { x, y, z }, palette_index as usize))
    }

}
