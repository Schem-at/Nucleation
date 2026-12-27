use super::UniversalSchematic;
use crate::block_position::BlockPosition;
use crate::bounding_box::BoundingBox;
use crate::definition_region::DefinitionRegion;
use crate::region::Region;
use crate::BlockState;
use std::collections::HashMap;

impl UniversalSchematic {
    pub fn get_all_regions(&self) -> HashMap<String, &Region> {
        let mut all_regions = HashMap::new();
        all_regions.insert(self.default_region_name.clone(), &self.default_region);
        all_regions.extend(
            self.other_regions
                .iter()
                .map(|(name, region)| (name.clone(), region)),
        );
        all_regions
    }


    /// The named region `name`, created at `origin` on first use. Looks the
    /// region up by `&str`, so the key is only allocated on creation.
    pub(super) fn named_region_mut(&mut self, name: &str, origin: (i32, i32, i32)) -> &mut Region {
        if !self.other_regions.contains_key(name) {
            self.other_regions.insert(
                name.to_string(),
                Region::new(name.to_string(), origin, (1, 1, 1)),
            );
        }
        self.other_regions
            .get_mut(name)
            .expect("named region was just ensured")
    }


    /// Does `region` actually HOLD content at `pos`?
    ///
    /// True only inside the region's TIGHT bounds — the extent of the blocks it
    /// really has. A region that never wrote near `pos` claims nothing there, so
    /// it cannot shadow a layer below it with phantom air.
    pub(super) fn region_holds(region: &Region, pos: (i32, i32, i32)) -> bool {
        region.get_tight_bounds().is_some_and(|bb| bb.contains(pos))
    }


    pub fn get_region_names(&self) -> Vec<String> {
        let mut names = vec![self.default_region_name.clone()];
        let mut named: Vec<_> = self.other_regions.keys().cloned().collect();
        named.sort_unstable();
        names.extend(named);
        names
    }


    pub fn get_region_from_index(&self, index: usize) -> Option<&Region> {
        if index == 0 {
            Some(&self.default_region)
        } else {
            Self::sorted_named_regions(self).get(index - 1).copied()
        }
    }


    pub fn get_region_bounding_box(&self, region_name: &str) -> Option<BoundingBox> {
        if region_name == self.default_region_name {
            Some(self.default_region.get_bounding_box())
        } else {
            self.other_regions
                .get(region_name)
                .map(|region| region.get_bounding_box())
        }
    }


    pub fn get_schematic_bounding_box(&self) -> Option<BoundingBox> {
        let mut bounding_box = self.default_region.get_bounding_box();

        for region in self.other_regions.values() {
            bounding_box = bounding_box.union(&region.get_bounding_box());
        }

        Some(bounding_box)
    }


    pub fn get_bounding_box(&self) -> BoundingBox {
        let mut bounding_box = self.default_region.get_bounding_box();

        for region in self.other_regions.values() {
            let region_bb = region.get_bounding_box();
            bounding_box = bounding_box.union(&region_bb);
        }

        bounding_box
    }


    /// Leave at most one `minecraft:air` entry in the region's palette.
    ///
    /// Readers can hand over several: a Sponge v3 palette always gets a spare
    /// trailing air slot. The region counts blocks against the first air entry
    /// but resolves new air writes to the last, so with duplicates every air
    /// cell written later (by `stamp_box`, `set_block`, ...) counts as a block.
    fn merge_duplicate_air(region: &mut Region) {
        let is_air = |block: &BlockState| block.name == "minecraft:air";
        let duplicated = |region: &Region| {
            region.palette.iter().filter(|block| is_air(block)).count() > 1
        };
        if !duplicated(region) {
            return;
        }
        // Dropping unused trailing entries leaves the other indices as they are.
        let (counts, _) = region.palette_counts();
        while duplicated(region)
            && region.palette.last().is_some_and(is_air)
            && counts[region.palette.len() - 1] == 0
        {
            region.palette.pop();
        }
        if duplicated(region) {
            region.canonicalize_palette();
        } else {
            region.rebuild_palette_index();
        }
    }


    pub fn add_region(&mut self, mut region: Region) -> bool {
        Self::merge_duplicate_air(&mut region);
        if region.name == self.default_region_name {
            self.default_region = region;
            true
        } else if self.other_regions.contains_key(&region.name) {
            false
        } else {
            self.other_regions.insert(region.name.clone(), region);
            true
        }
    }


    pub fn remove_region(&mut self, name: &str) -> Option<Region> {
        if name == self.default_region_name {
            None // Cannot remove the default region
        } else {
            self.other_regions.remove(name)
        }
    }


    pub fn has_region(&self, name: &str) -> bool {
        name == self.default_region_name || self.other_regions.contains_key(name)
    }


    pub fn create_schematic_region(&mut self, name: &str) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("Region name cannot be empty".to_string());
        }
        if self.has_region(name) {
            return Err(format!("Region '{name}' already exists"));
        }

        self.other_regions.insert(
            name.to_string(),
            Region::new(name.to_string(), (0, 0, 0), (1, 1, 1)),
        );
        Ok(())
    }


    pub fn remove_schematic_region(&mut self, name: &str) -> Result<Region, String> {
        if name == self.default_region_name {
            return Err("The default region cannot be removed".to_string());
        }
        self.other_regions
            .remove(name)
            .ok_or_else(|| format!("Region '{name}' not found"))
    }


    pub fn rename_schematic_region(
        &mut self,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), String> {
        if old_name == self.default_region_name {
            return Err("The default region cannot be renamed".to_string());
        }
        if new_name.trim().is_empty() {
            return Err("Region name cannot be empty".to_string());
        }
        if self.has_region(new_name) {
            return Err(format!("Region '{new_name}' already exists"));
        }

        let mut region = self
            .other_regions
            .remove(old_name)
            .ok_or_else(|| format!("Region '{old_name}' not found"))?;
        region.name = new_name.to_string();
        self.other_regions.insert(new_name.to_string(), region);
        Ok(())
    }


    pub fn get_region(&self, name: &str) -> Option<&Region> {
        if name == self.default_region_name {
            Some(&self.default_region)
        } else {
            self.other_regions.get(name)
        }
    }


    pub fn get_region_mut(&mut self, name: &str) -> Option<&mut Region> {
        if name == self.default_region_name {
            Some(&mut self.default_region)
        } else {
            self.other_regions.get_mut(name)
        }
    }


    pub fn get_merged_region(&self) -> Region {
        let named_regions = Self::sorted_named_regions(self);
        let mut merged_region = match named_regions.last() {
            Some(region) => (*region).clone(),
            None => return self.default_region.clone(),
        };

        for region in named_regions[..named_regions.len() - 1].iter().rev() {
            merged_region.merge_with_precedence(region);
        }
        merged_region.merge_with_precedence(&self.default_region);
        merged_region.name = self.default_region_name.clone();
        merged_region.entities = self
            .default_region
            .entities
            .iter()
            .chain(
                named_regions
                    .iter()
                    .flat_map(|region| region.entities.iter()),
            )
            .cloned()
            .collect();
        merged_region
    }


    pub fn get_default_region_mut(&mut self) -> &mut Region {
        &mut self.default_region
    }


    /// Swap the default region with another region by name
    pub fn swap_default_region(&mut self, region_name: &str) -> Result<(), String> {
        if region_name == self.default_region_name {
            return Ok(()); // Already the default region
        }

        if let Some(new_default) = self.other_regions.remove(region_name) {
            let old_default = std::mem::replace(&mut self.default_region, new_default);
            let old_default_name = self.default_region_name.clone();

            // Update the default region name
            self.default_region_name = region_name.to_string();

            // Put the old default into other_regions
            self.other_regions.insert(old_default_name, old_default);

            Ok(())
        } else {
            Err(format!("Region '{}' not found", region_name))
        }
    }


    /// Set a new default region directly
    pub fn set_default_region(&mut self, mut region: Region) -> Region {
        Self::merge_duplicate_air(&mut region);
        let old_default = std::mem::replace(&mut self.default_region, region);
        self.default_region_name = self.default_region.name.clone();
        old_default
    }


    /// Every region in precedence order: the default region, then named
    /// regions by name. Unlike walking `other_regions` directly, the order is
    /// the same on every run.
    pub(crate) fn regions_by_name(&self) -> impl Iterator<Item = &Region> {
        std::iter::once(&self.default_region).chain(Self::sorted_named_regions(self))
    }

    pub(super) fn sorted_named_regions(source: &UniversalSchematic) -> Vec<&Region> {
        let mut regions: Vec<_> = source.other_regions.iter().collect();
        regions.sort_unstable_by_key(|(left, _)| *left);
        regions.into_iter().map(|(_, region)| region).collect()
    }


    pub(crate) fn region_stamp_bounds(region: &Region) -> Option<BoundingBox> {
        let mut bounds = region.get_tight_bounds();
        for entity in &region.entities {
            let position = (
                entity.position.0.floor() as i32,
                entity.position.1.floor() as i32,
                entity.position.2.floor() as i32,
            );
            match &mut bounds {
                Some(bounds) => {
                    bounds.min.0 = bounds.min.0.min(position.0);
                    bounds.min.1 = bounds.min.1.min(position.1);
                    bounds.min.2 = bounds.min.2.min(position.2);
                    bounds.max.0 = bounds.max.0.max(position.0);
                    bounds.max.1 = bounds.max.1.max(position.1);
                    bounds.max.2 = bounds.max.2.max(position.2);
                }
                None => bounds = Some(BoundingBox::new(position, position)),
            }
        }
        bounds
    }


    fn stamp_offset(bounds: &BoundingBox, target: (i32, i32, i32)) -> (i64, i64, i64) {
        (
            target.0 as i64 - bounds.min.0 as i64,
            target.1 as i64 - bounds.min.1 as i64,
            target.2 as i64 - bounds.min.2 as i64,
        )
    }


    fn stamp_destination(
        source: (i32, i32, i32),
        offset: (i64, i64, i64),
    ) -> Result<(i32, i32, i32), String> {
        Ok((
            Self::checked_coord(source.0 as i64 + offset.0)?,
            Self::checked_coord(source.1 as i64 + offset.1)?,
            Self::checked_coord(source.2 as i64 + offset.2)?,
        ))
    }


    /// Stamp a merged schematic box into the default region. Excluded source blocks are skipped,
    /// preserving the destination. Written cells, including air, clear stale block entities.
    pub fn stamp_box(
        &mut self,
        source: &UniversalSchematic,
        bounds: &BoundingBox,
        target: (i32, i32, i32),
        excluded_blocks: &[BlockState],
    ) -> Result<(), String> {
        let offset = Self::stamp_offset(bounds, target);
        Self::stamp_destination(bounds.min, offset)?;
        Self::stamp_destination(bounds.max, offset)?;
        let named_regions = Self::sorted_named_regions(source);
        // A cell belongs to the first region, in precedence order (default,
        // then named regions by name), whose visible content contains it.
        let mut layers: Vec<(&Region, BoundingBox)> = Vec::new();
        for region in std::iter::once(&source.default_region).chain(named_regions.iter().copied())
        {
            if let Some(clip) = region
                .get_tight_bounds()
                .and_then(|visible| visible.intersection(bounds))
            {
                layers.push((region, clip));
            }
        }
        let clips: Vec<BoundingBox> = layers.iter().map(|(_, clip)| clip.clone()).collect();
        for (index, (region, clip)) in layers.iter().enumerate() {
            self.default_region
                .stamp_from(region, clip, offset, excluded_blocks, &clips[..index]);
        }
        for entity in source.default_region.entities.iter().chain(
            named_regions
                .iter()
                .flat_map(|region| region.entities.iter()),
        ) {
            let position = (
                entity.position.0.floor() as i32,
                entity.position.1.floor() as i32,
                entity.position.2.floor() as i32,
            );
            if bounds.contains(position) {
                let mut copied = entity.clone();
                copied.position = (
                    entity.position.0 + offset.0 as f64,
                    entity.position.1 + offset.1 as f64,
                    entity.position.2 + offset.2 as f64,
                );
                self.add_entity(copied);
            }
        }
        Ok(())
    }


    /// Stamp one explicitly named source region into the default region.
    pub fn stamp_region(
        &mut self,
        source: &UniversalSchematic,
        region_name: &str,
        target: (i32, i32, i32),
        excluded_blocks: &[BlockState],
    ) -> Result<(), String> {
        let source_region = source
            .get_region(region_name)
            .ok_or_else(|| format!("Region '{region_name}' not found"))?;
        let Some(bounds) = Self::region_stamp_bounds(source_region) else {
            return Ok(());
        };
        let offset = Self::stamp_offset(&bounds, target);
        Self::stamp_destination(bounds.min, offset)?;
        Self::stamp_destination(bounds.max, offset)?;
        // Cells outside the source allocation have no block to stamp.
        if let Some(clip) = bounds.intersection(&source_region.get_bounding_box()) {
            self.default_region
                .stamp_from(source_region, &clip, offset, excluded_blocks, &[]);
        }
        for entity in &source_region.entities {
            let mut copied = entity.clone();
            copied.position = (
                entity.position.0 + offset.0 as f64,
                entity.position.1 + offset.1 as f64,
                entity.position.2 + offset.2 as f64,
            );
            self.add_entity(copied);
        }
        Ok(())
    }


    /// Compatibility alias for `stamp_box`.
    pub fn copy_region(
        &mut self,
        source: &UniversalSchematic,
        bounds: &BoundingBox,
        target: (i32, i32, i32),
        excluded_blocks: &[BlockState],
    ) -> Result<(), String> {
        self.stamp_box(source, bounds, target, excluded_blocks)
    }


    pub fn create_schematic_from_region(&self, bounds: &BoundingBox) -> Self {
        let mut new_schematic =
            UniversalSchematic::new(format!("Region_{}", self.default_region_name));

        // Normalize coordinates to start at 0,0,0 in the new schematic
        let offset = (-bounds.min.0, -bounds.min.1, -bounds.min.2);

        // Copy blocks
        for x in bounds.min.0..=bounds.max.0 {
            for y in bounds.min.1..=bounds.max.1 {
                for z in bounds.min.2..=bounds.max.2 {
                    if let Some(block) = self.get_block(x, y, z) {
                        let new_x = x + offset.0;
                        let new_y = y + offset.1;
                        let new_z = z + offset.2;
                        new_schematic.set_block(new_x, new_y, new_z, block);
                    }
                }
            }
        }

        // Copy block entities
        for x in bounds.min.0..=bounds.max.0 {
            for y in bounds.min.1..=bounds.max.1 {
                for z in bounds.min.2..=bounds.max.2 {
                    let pos = BlockPosition { x, y, z };
                    if let Some(block_entity) = self.get_block_entity(pos) {
                        let mut new_block_entity = block_entity.clone();
                        new_block_entity.position = (
                            block_entity.position.0 + offset.0,
                            block_entity.position.1 + offset.1,
                            block_entity.position.2 + offset.2,
                        );
                        new_schematic.set_block_entity(
                            BlockPosition {
                                x: x + offset.0,
                                y: y + offset.1,
                                z: z + offset.2,
                            },
                            new_block_entity,
                        );
                    }
                }
            }
        }

        // Copy entities that are within the bounds
        let mut entities_to_copy = Vec::new();

        // Check default region
        for entity in &self.default_region.entities {
            let entity_pos = (
                entity.position.0.floor() as i32,
                entity.position.1.floor() as i32,
                entity.position.2.floor() as i32,
            );

            if bounds.contains(entity_pos) {
                let mut new_entity = entity.clone();
                new_entity.position = (
                    entity.position.0 + offset.0 as f64,
                    entity.position.1 + offset.1 as f64,
                    entity.position.2 + offset.2 as f64,
                );
                entities_to_copy.push(new_entity);
            }
        }

        // Check other regions
        for region in self.other_regions.values() {
            for entity in &region.entities {
                let entity_pos = (
                    entity.position.0.floor() as i32,
                    entity.position.1.floor() as i32,
                    entity.position.2.floor() as i32,
                );

                if bounds.contains(entity_pos) {
                    let mut new_entity = entity.clone();
                    new_entity.position = (
                        entity.position.0 + offset.0 as f64,
                        entity.position.1 + offset.1 as f64,
                        entity.position.2 + offset.2 as f64,
                    );
                    entities_to_copy.push(new_entity);
                }
            }
        }

        // Add all collected entities
        for entity in entities_to_copy {
            new_schematic.add_entity(entity);
        }

        new_schematic
    }


    /// Create a new definition region and return a mutable reference to it for chaining
    pub fn create_region(
        &mut self,
        name: String,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
    ) -> &mut DefinitionRegion {
        let mut region = DefinitionRegion::new();
        region.add_bounds(min, max);
        self.definition_regions.insert(name.clone(), region);
        self.definition_regions.get_mut(&name).unwrap()
    }


    /// Get a mutable reference to a definition region for chaining
    pub fn get_definition_region_mut(&mut self, name: &str) -> Option<&mut DefinitionRegion> {
        self.definition_regions.get_mut(name)
    }
}
