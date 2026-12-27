use super::UniversalSchematic;
use crate::block_position::BlockPosition;
use crate::region::Region;

impl UniversalSchematic {
    /// Stack/repeat this schematic multiple times along an axis, returning a new schematic
    ///
    /// # Arguments
    /// * `count` - Number of additional copies (total instances will be count + 1, including original)
    /// * `axis` - Which axis to stack along ('x', 'y', or 'z')
    /// * `spacing` - Spacing between instances (0 = touching)
    ///
    /// # Example
    /// ```
    /// use nucleation::UniversalSchematic;
    ///
    /// let mut one_bit = UniversalSchematic::new("bit".into());
    /// one_bit.set_block_str(0, 0, 0, "minecraft:stone");
    /// one_bit.set_block_str(1, 0, 0, "minecraft:redstone_lamp");
    ///
    /// // 3 more copies along X: 4 bits side by side.
    /// let four_bit = one_bit.stack(3, 'x', 0)?;
    ///
    /// assert_eq!(four_bit.total_blocks(), 8);
    /// assert_eq!(four_bit.get_block(7, 0, 0).unwrap().name, "minecraft:redstone_lamp");
    /// # Ok::<(), String>(())
    /// ```
    pub fn stack(&self, count: usize, axis: char, spacing: i32) -> Result<Self, String> {
        if count == 0 {
            return Ok(self.clone());
        }

        let bbox = self.get_bounding_box();
        let size = bbox.get_dimensions();

        // Calculate step size based on axis
        let (step_x, step_y, step_z) = match axis.to_lowercase().next().unwrap() {
            'x' => (size.0 + spacing, 0, 0),
            'y' => (0, size.1 + spacing, 0),
            'z' => (0, 0, size.2 + spacing),
            _ => return Err(format!("Invalid axis '{}', must be 'x', 'y', or 'z'", axis)),
        };

        let mut result = UniversalSchematic::new(format!(
            "{}_stacked",
            self.metadata
                .name
                .as_ref()
                .unwrap_or(&"schematic".to_string())
        ));

        // Copy all blocks from each instance
        for instance in 0..=count {
            let offset_x = step_x * instance as i32;
            let offset_y = step_y * instance as i32;
            let offset_z = step_z * instance as i32;

            // Copy all blocks from this schematic
            for (pos, block_state) in self.iter_blocks() {
                result.set_block(
                    pos.x + offset_x,
                    pos.y + offset_y,
                    pos.z + offset_z,
                    &block_state.clone(),
                );
            }

            // Copy block entities from default region
            for block_entity in self.default_region.get_block_entities_as_list() {
                let pos = block_entity.position;
                result.set_block_entity(
                    BlockPosition {
                        x: pos.0 + offset_x,
                        y: pos.1 + offset_y,
                        z: pos.2 + offset_z,
                    },
                    block_entity.clone(),
                );
            }
        }

        Ok(result)
    }


    /// Stack/repeat this schematic in-place, modifying the current schematic
    ///
    /// This is more memory-efficient than `stack()` if you don't need the original.
    ///
    /// # Arguments
    /// * `count` - Number of additional copies to add
    /// * `axis` - Which axis to stack along ('x', 'y', or 'z')
    /// * `spacing` - Spacing between instances (0 = touching)
    pub fn stack_in_place(&mut self, count: usize, axis: char, spacing: i32) -> Result<(), String> {
        if count == 0 {
            return Ok(());
        }

        let bbox = self.get_bounding_box();
        let size = bbox.get_dimensions();

        // Calculate step size based on axis
        let (step_x, step_y, step_z) = match axis.to_lowercase().next().unwrap() {
            'x' => (size.0 + spacing, 0, 0),
            'y' => (0, size.1 + spacing, 0),
            'z' => (0, 0, size.2 + spacing),
            _ => return Err(format!("Invalid axis '{}', must be 'x', 'y', or 'z'", axis)),
        };

        // Collect all blocks and entities from the original (instance 0)
        let original_blocks: Vec<_> = self
            .iter_blocks()
            .map(|(pos, block)| (pos, block.clone()))
            .collect();

        let original_entities: Vec<_> = self.default_region.get_block_entities_as_list();

        // Add copies for instances 1..=count
        for instance in 1..=count {
            let offset_x = step_x * instance as i32;
            let offset_y = step_y * instance as i32;
            let offset_z = step_z * instance as i32;

            for (pos, block_state) in &original_blocks {
                self.set_block(
                    pos.x + offset_x,
                    pos.y + offset_y,
                    pos.z + offset_z,
                    &block_state.clone(),
                );
            }

            for block_entity in &original_entities {
                let pos = block_entity.position;
                self.set_block_entity(
                    BlockPosition {
                        x: pos.0 + offset_x,
                        y: pos.1 + offset_y,
                        z: pos.2 + offset_z,
                    },
                    block_entity.clone(),
                );
            }
        }

        Ok(())
    }


    fn normalized_quarter_turn(degrees: i32) -> Result<i32, String> {
        if degrees % 90 != 0 {
            return Err(format!(
                "Rotation must be a multiple of 90 degrees, got {degrees}"
            ));
        }
        Ok(degrees.rem_euclid(360))
    }


    pub(super) fn checked_coord(value: i64) -> Result<i32, String> {
        i32::try_from(value).map_err(|_| "Transform exceeds the i32 coordinate range".to_string())
    }


    fn checked_delta(target: i32, current: i32) -> Result<i32, String> {
        Self::checked_coord(target as i64 - current as i64)
    }


    /// Flip the default region along the X axis.
    pub fn flip_x(&mut self) {
        self.default_region.flip_x();
    }


    /// Flip the default region along the Y axis.
    pub fn flip_y(&mut self) {
        self.default_region.flip_y();
    }


    /// Flip the default region along the Z axis.
    pub fn flip_z(&mut self) {
        self.default_region.flip_z();
    }


    /// Rotate the default region around the Y axis (horizontal plane).
    pub fn rotate_y(&mut self, degrees: i32) -> Result<(), String> {
        self.default_region
            .rotate_y(Self::normalized_quarter_turn(degrees)?);
        Ok(())
    }


    /// Rotate the default region around the X axis.
    pub fn rotate_x(&mut self, degrees: i32) -> Result<(), String> {
        self.default_region
            .rotate_x(Self::normalized_quarter_turn(degrees)?);
        Ok(())
    }


    /// Rotate the default region around the Z axis.
    pub fn rotate_z(&mut self, degrees: i32) -> Result<(), String> {
        self.default_region
            .rotate_z(Self::normalized_quarter_turn(degrees)?);
        Ok(())
    }


    /// Translate the default region.
    pub fn translate(&mut self, dx: i32, dy: i32, dz: i32) -> Result<(), String> {
        self.default_region.translate(dx, dy, dz)
    }


    /// Flip a specific region along the X axis.
    pub fn flip_region_x(&mut self, region_name: &str) -> Result<(), String> {
        self.get_region_mut(region_name)
            .ok_or_else(|| format!("Region '{region_name}' not found"))?
            .flip_x();
        Ok(())
    }


    /// Flip a specific region along the Y axis.
    pub fn flip_region_y(&mut self, region_name: &str) -> Result<(), String> {
        self.get_region_mut(region_name)
            .ok_or_else(|| format!("Region '{region_name}' not found"))?
            .flip_y();
        Ok(())
    }


    /// Flip a specific region along the Z axis.
    pub fn flip_region_z(&mut self, region_name: &str) -> Result<(), String> {
        self.get_region_mut(region_name)
            .ok_or_else(|| format!("Region '{region_name}' not found"))?
            .flip_z();
        Ok(())
    }


    /// Rotate a specific region around the Y axis.
    pub fn rotate_region_y(&mut self, region_name: &str, degrees: i32) -> Result<(), String> {
        let degrees = Self::normalized_quarter_turn(degrees)?;
        self.get_region_mut(region_name)
            .ok_or_else(|| format!("Region '{region_name}' not found"))?
            .rotate_y(degrees);
        Ok(())
    }


    /// Rotate a specific region around the X axis.
    pub fn rotate_region_x(&mut self, region_name: &str, degrees: i32) -> Result<(), String> {
        let degrees = Self::normalized_quarter_turn(degrees)?;
        self.get_region_mut(region_name)
            .ok_or_else(|| format!("Region '{region_name}' not found"))?
            .rotate_x(degrees);
        Ok(())
    }


    /// Rotate a specific region around the Z axis.
    pub fn rotate_region_z(&mut self, region_name: &str, degrees: i32) -> Result<(), String> {
        let degrees = Self::normalized_quarter_turn(degrees)?;
        self.get_region_mut(region_name)
            .ok_or_else(|| format!("Region '{region_name}' not found"))?
            .rotate_z(degrees);
        Ok(())
    }


    /// Translate a specific region without affecting its siblings.
    pub fn translate_region(
        &mut self,
        region_name: &str,
        dx: i32,
        dy: i32,
        dz: i32,
    ) -> Result<(), String> {
        self.get_region_mut(region_name)
            .ok_or_else(|| format!("Region '{region_name}' not found"))?
            .translate(dx, dy, dz)
    }


    /// Translate every schematic region as one rigid object. The operation is
    /// transactional: coordinate overflow leaves the schematic unchanged.
    pub fn translate_schematic(&mut self, dx: i32, dy: i32, dz: i32) -> Result<(), String> {
        let mut transformed = self.clone();
        transformed.default_region.translate(dx, dy, dz)?;
        for region in transformed.other_regions.values_mut() {
            region.translate(dx, dy, dz)?;
        }
        *self = transformed;
        Ok(())
    }


    fn rotate_schematic_x_90(&mut self) -> Result<(), String> {
        let overall = self
            .get_schematic_bounding_box()
            .ok_or_else(|| "Schematic has no bounds".to_string())?;
        let global_size_z = overall.max.2 as i64 - overall.min.2 as i64 + 1;
        let (global_min_y, global_min_z) = (overall.min.1 as i64, overall.min.2 as i64);
        let rotate = |region: &mut Region| -> Result<(), String> {
            let old = region.get_bounding_box();
            let old_size_z = old.get_dimensions().2 as i64;
            let desired_y =
                global_min_y + global_size_z - (old.min.2 as i64 - global_min_z) - old_size_z;
            let desired_z = global_min_z + (old.min.1 as i64 - global_min_y);
            region.rotate_x_90_at((
                region.position.0,
                Self::checked_coord(desired_y)?,
                Self::checked_coord(desired_z)?,
            ))
        };
        rotate(&mut self.default_region)?;
        for region in self.other_regions.values_mut() {
            rotate(region)?;
        }
        Ok(())
    }


    fn rotate_schematic_y_90(&mut self) -> Result<(), String> {
        let overall = self
            .get_schematic_bounding_box()
            .ok_or_else(|| "Schematic has no bounds".to_string())?;
        let global_size_z = overall.max.2 as i64 - overall.min.2 as i64 + 1;
        let (global_min_x, global_min_z) = (overall.min.0 as i64, overall.min.2 as i64);
        let rotate = |region: &mut Region| -> Result<(), String> {
            let old = region.get_bounding_box();
            let old_size_z = old.get_dimensions().2 as i64;
            let desired_x =
                global_min_x + global_size_z - (old.min.2 as i64 - global_min_z) - old_size_z;
            let desired_z = global_min_z + (old.min.0 as i64 - global_min_x);
            region.rotate_y_90_at((
                Self::checked_coord(desired_x)?,
                region.position.1,
                Self::checked_coord(desired_z)?,
            ))
        };
        rotate(&mut self.default_region)?;
        for region in self.other_regions.values_mut() {
            rotate(region)?;
        }
        Ok(())
    }


    fn rotate_schematic_z_90(&mut self) -> Result<(), String> {
        let overall = self
            .get_schematic_bounding_box()
            .ok_or_else(|| "Schematic has no bounds".to_string())?;
        let global_size_y = overall.max.1 as i64 - overall.min.1 as i64 + 1;
        let (global_min_x, global_min_y) = (overall.min.0 as i64, overall.min.1 as i64);
        let rotate = |region: &mut Region| -> Result<(), String> {
            let old = region.get_bounding_box();
            let old_size_y = old.get_dimensions().1 as i64;
            let desired_x =
                global_min_x + global_size_y - (old.min.1 as i64 - global_min_y) - old_size_y;
            let desired_y = global_min_y + (old.min.0 as i64 - global_min_x);
            region.rotate_z_90_at((
                Self::checked_coord(desired_x)?,
                Self::checked_coord(desired_y)?,
                region.position.2,
            ))
        };
        rotate(&mut self.default_region)?;
        for region in self.other_regions.values_mut() {
            rotate(region)?;
        }
        Ok(())
    }


    fn rotate_schematic_with(
        &mut self,
        degrees: i32,
        quarter_turn: fn(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let rotations = Self::normalized_quarter_turn(degrees)? / 90;
        let mut transformed = self.clone();
        for _ in 0..rotations {
            quarter_turn(&mut transformed)?;
        }
        *self = transformed;
        Ok(())
    }


    pub fn rotate_schematic_x(&mut self, degrees: i32) -> Result<(), String> {
        self.rotate_schematic_with(degrees, Self::rotate_schematic_x_90)
    }


    pub fn rotate_schematic_y(&mut self, degrees: i32) -> Result<(), String> {
        self.rotate_schematic_with(degrees, Self::rotate_schematic_y_90)
    }


    pub fn rotate_schematic_z(&mut self, degrees: i32) -> Result<(), String> {
        self.rotate_schematic_with(degrees, Self::rotate_schematic_z_90)
    }


    fn flip_schematic_axis(&mut self, axis: char) -> Result<(), String> {
        let overall = self
            .get_schematic_bounding_box()
            .ok_or_else(|| "Schematic has no bounds".to_string())?;
        let mut transformed = self.clone();
        let flip = |region: &mut Region| -> Result<(), String> {
            let old = region.get_bounding_box();
            let (target, current) = match axis {
                'x' => {
                    region.flip_x();
                    (
                        Self::checked_coord(
                            overall.min.0 as i64 + overall.max.0 as i64 - old.max.0 as i64,
                        )?,
                        region.position.0,
                    )
                }
                'y' => {
                    region.flip_y();
                    (
                        Self::checked_coord(
                            overall.min.1 as i64 + overall.max.1 as i64 - old.max.1 as i64,
                        )?,
                        region.position.1,
                    )
                }
                'z' => {
                    region.flip_z();
                    (
                        Self::checked_coord(
                            overall.min.2 as i64 + overall.max.2 as i64 - old.max.2 as i64,
                        )?,
                        region.position.2,
                    )
                }
                _ => unreachable!(),
            };
            let delta = Self::checked_delta(target, current)?;
            match axis {
                'x' => region.translate(delta, 0, 0),
                'y' => region.translate(0, delta, 0),
                'z' => region.translate(0, 0, delta),
                _ => unreachable!(),
            }
        };
        flip(&mut transformed.default_region)?;
        for region in transformed.other_regions.values_mut() {
            flip(region)?;
        }
        *self = transformed;
        Ok(())
    }


    pub fn flip_schematic_x(&mut self) -> Result<(), String> {
        self.flip_schematic_axis('x')
    }


    pub fn flip_schematic_y(&mut self) -> Result<(), String> {
        self.flip_schematic_axis('y')
    }


    pub fn flip_schematic_z(&mut self) -> Result<(), String> {
        self.flip_schematic_axis('z')
    }

}
