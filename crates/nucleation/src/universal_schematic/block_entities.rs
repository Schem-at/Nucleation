use super::UniversalSchematic;
use crate::block_entity::BlockEntity;
use crate::block_position::BlockPosition;
use crate::entity::Entity;
use crate::region::Region;
use crate::utils::NbtValue;

impl UniversalSchematic {
    pub fn get_block_entity(&self, position: BlockPosition) -> Option<&BlockEntity> {
        // Check default region first
        if self
            .default_region
            .get_bounding_box()
            .contains((position.x, position.y, position.z))
        {
            if let Some(entity) = self.default_region.get_block_entity(position) {
                return Some(entity);
            }
        }

        // Check named regions in stable lexicographic precedence.
        for region in Self::sorted_named_regions(self) {
            if region
                .get_bounding_box()
                .contains((position.x, position.y, position.z))
            {
                if let Some(entity) = region.get_block_entity(position) {
                    return Some(entity);
                }
            }
        }
        None
    }


    pub fn get_block_entities_as_list(&self) -> Vec<BlockEntity> {
        let mut block_entities = Vec::new();
        block_entities.extend(self.default_region.get_block_entities_as_list());
        for region in Self::sorted_named_regions(self) {
            block_entities.extend(region.get_block_entities_as_list());
        }
        block_entities
    }


    pub fn get_entities_as_list(&self) -> Vec<Entity> {
        let mut entities = Vec::new();
        entities.extend(self.default_region.entities.clone());
        for region in Self::sorted_named_regions(self) {
            entities.extend(region.entities.clone());
        }
        entities
    }


    pub fn set_block_entity(&mut self, position: BlockPosition, block_entity: BlockEntity) -> bool {
        self.default_region.set_block_entity(position, block_entity)
    }


    /// Sets a block with NBT data in one convenient call
    ///
    /// # Arguments
    /// * `x`, `y`, `z` - Block coordinates
    /// * `block_name` - Block name with optional properties (e.g., "minecraft:sign[rotation=0]")
    /// * `nbt_data` - NBT data as a HashMap (keys and values as strings for JSON compatibility)
    ///
    /// # Examples
    /// ```
    /// use nucleation::UniversalSchematic;
    /// use std::collections::HashMap;
    ///
    /// let mut schematic = UniversalSchematic::new("test".to_string());
    /// let mut nbt = HashMap::new();
    /// nbt.insert("Text1".to_string(), r#"{"text":"Hello"}"#.to_string());
    /// schematic.set_block_with_nbt(0, 0, 0, "minecraft:sign", nbt).unwrap();
    /// ```
    pub fn set_block_with_nbt(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        block_name: &str,
        nbt_data: std::collections::HashMap<String, String>,
    ) -> Result<bool, String> {
        // Parse block name (may include properties like [rotation=0])
        let (block_state, _) = Self::parse_block_string(block_name)?;

        // Set the basic block first
        if !self.set_block(x, y, z, &block_state) {
            return Ok(false);
        }

        // Create block entity with NBT data
        let mut block_entity = BlockEntity::new(block_state.name.to_string(), (x, y, z));

        for (key, value) in nbt_data {
            // Try to parse value as NbtValue
            let nbt_value = Self::parse_nbt_value(&value);
            block_entity = block_entity.with_nbt_data(key, nbt_value);
        }

        self.set_block_entity(BlockPosition { x, y, z }, block_entity);
        Ok(true)
    }


    /// Helper function to parse a string value into an appropriate NbtValue
    pub(super) fn parse_nbt_value(value: &str) -> NbtValue {
        // If it's a JSON string (for Text components), keep as string
        if value.starts_with('{') && value.ends_with('}') {
            return NbtValue::String(value.to_string());
        }

        // Try to parse as integer
        if let Ok(i) = value.parse::<i32>() {
            return NbtValue::Int(i);
        }

        // Try to parse as float
        if let Ok(f) = value.parse::<f32>() {
            return NbtValue::Float(f);
        }

        // Try to parse as boolean
        if let Ok(b) = value.parse::<bool>() {
            return NbtValue::Byte(if b { 1 } else { 0 });
        }

        // Default to string
        NbtValue::String(value.to_string())
    }


    pub fn set_block_entity_in_region(
        &mut self,
        region_name: &str,
        position: BlockPosition,
        block_entity: BlockEntity,
    ) -> bool {
        if region_name == self.default_region_name {
            self.default_region.set_block_entity(position, block_entity)
        } else {
            let region = self.named_region_mut(region_name, (position.x, position.y, position.z));
            region.set_block_entity(position, block_entity)
        }
    }


    /// Read a position-aware owned block entity from exactly one region.
    ///
    /// Block-entity templates are internally deduplicated, so borrowed template
    /// positions are not authoritative after transforms. This accessor always
    /// materializes the queried store coordinate.
    pub fn get_block_entity_in_region(
        &self,
        region_name: &str,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<BlockEntity> {
        let position = BlockPosition { x, y, z };
        let mut entity = self
            .get_region(region_name)?
            .get_block_entity(position)?
            .clone();
        entity.position = (x, y, z);
        Some(entity)
    }


    /// Position-aware owned counterpart to the historical borrowed accessor.
    pub fn get_block_entity_owned(&self, position: BlockPosition) -> Option<BlockEntity> {
        let mut entity = self.get_block_entity(position)?.clone();
        entity.position = (position.x, position.y, position.z);
        Some(entity)
    }


    pub fn add_block_entity_in_region(
        &mut self,
        region_name: &str,
        block_entity: BlockEntity,
    ) -> bool {
        if region_name == self.default_region_name {
            self.default_region.add_block_entity(block_entity);
            true
        } else {
            let region = self.named_region_mut(region_name, block_entity.position);
            region.add_block_entity(block_entity);
            true
        }
    }


    pub fn remove_block_entity_in_region(
        &mut self,
        region_name: &str,
        position: (i32, i32, i32),
    ) -> Option<BlockEntity> {
        if region_name == self.default_region_name {
            self.default_region.remove_block_entity(position)
        } else {
            self.other_regions
                .get_mut(region_name)?
                .remove_block_entity(position)
        }
    }


    pub fn add_block_entity(&mut self, block_entity: BlockEntity) -> bool {
        self.default_region.add_block_entity(block_entity);
        true
    }


    pub fn remove_block_entity(&mut self, position: (i32, i32, i32)) -> Option<BlockEntity> {
        self.default_region.remove_block_entity(position)
    }


    pub fn add_entity_in_region(&mut self, region_name: &str, entity: Entity) -> bool {
        if region_name == self.default_region_name {
            self.default_region.add_entity(entity);
            true
        } else {
            let region = self
                .other_regions
                .entry(region_name.to_string())
                .or_insert_with(|| {
                    let rounded_position = (
                        entity.position.0.round() as i32,
                        entity.position.1.round() as i32,
                        entity.position.2.round() as i32,
                    );
                    Region::new(region_name.to_string(), rounded_position, (1, 1, 1))
                });
            region.add_entity(entity);
            true
        }
    }


    pub fn remove_entity_in_region(&mut self, region_name: &str, index: usize) -> Option<Entity> {
        if region_name == self.default_region_name {
            self.default_region.remove_entity(index)
        } else {
            self.other_regions
                .get_mut(region_name)?
                .remove_entity(index)
        }
    }


    pub fn add_entity(&mut self, entity: Entity) -> bool {
        self.default_region.add_entity(entity);
        true
    }


    pub fn remove_entity(&mut self, index: usize) -> Option<Entity> {
        self.default_region.remove_entity(index)
    }

}
