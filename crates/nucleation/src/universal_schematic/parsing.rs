use super::UniversalSchematic;
use crate::block_entity::BlockEntity;
use crate::region::Region;
use crate::utils::{NbtMap, NbtValue};
use crate::BlockState;
use rustc_hash::FxHashMap;
use smol_str::SmolStr;
use std::collections::HashMap;

impl UniversalSchematic {
    /// Parse `block_string` through the per-schematic cache and borrow the
    /// entry. Hits cost one string hash; nothing is cloned.
    pub(super) fn cached_block_string<'c>(
        cache: &'c mut FxHashMap<String, (BlockState, Option<std::sync::Arc<NbtMap>>)>,
        block_string: &str,
    ) -> Result<&'c (BlockState, Option<std::sync::Arc<NbtMap>>), String> {
        if !cache.contains_key(block_string) {
            if Self::strip_simulate_tag(block_string)?.is_some() {
                return Err(
                    "simulated placement is only supported via `set_block_from_string`".into(),
                );
            }
            let (mut block_state, nbt_data) = Self::parse_block_string(block_string)?;
            if block_state.name == "minecraft:jukebox" {
                let has_record = nbt_data
                    .as_ref()
                    .is_some_and(|nbt| nbt.contains_key("RecordItem"));
                block_state.set_property("has_record", has_record.to_string());
            }

            let nbt = nbt_data.map(|data| {
                let mut map = NbtMap::new();
                for (key, value) in data {
                    map.insert(key, value);
                }
                std::sync::Arc::new(map)
            });
            cache.insert(block_string.to_string(), (block_state, nbt));
        }
        Ok(&cache[block_string])
    }


    /// Place one block string at many positions. Equivalent to calling
    /// [`Self::set_block_from_string`] for each position in order, but the
    /// string is parsed once, the bounds grow once, the palette is looked up
    /// once, and an NBT-carrying string shares one parsed NBT payload across
    /// every position. Returns the number of positions written.
    pub fn set_blocks_from_string(
        &mut self,
        positions: &[(i32, i32, i32)],
        block_string: &str,
    ) -> Result<usize, String> {
        let Some(&first) = positions.first() else {
            return Ok(0);
        };
        // Simulated placement settles each block before the next.
        if Self::strip_simulate_tag(block_string)?.is_some() {
            for &(x, y, z) in positions {
                self.set_block_from_string(x, y, z, block_string)?;
            }
            return Ok(positions.len());
        }
        let (state, nbt) = Self::cached_block_string(&mut self.block_string_cache, block_string)?;
        let (state, nbt) = (state.clone(), nbt.clone());

        let (mut min, mut max) = (first, first);
        for &(x, y, z) in &positions[1..] {
            min = (min.0.min(x), min.1.min(y), min.2.min(z));
            max = (max.0.max(x), max.1.max(y), max.2.max(z));
        }
        self.ensure_bounds(min, max);
        let region = &mut self.default_region;
        let palette_index = region.get_or_insert_palette_by_state(&state);
        region.fill_positions(palette_index, positions);
        match nbt {
            // One entity per position (so `position` is always right), all
            // sharing the parsed NBT.
            Some(nbt) => {
                region.block_entities.reserve(positions.len());
                for &position in positions {
                    region.block_entities.set(
                        position,
                        BlockEntity {
                            id: state.name.clone(),
                            position,
                            nbt: std::sync::Arc::clone(&nbt),
                        },
                    );
                }
            }
            None if !region.block_entities.is_empty() => {
                for position in positions {
                    region.block_entities.discard(position);
                }
            }
            None => {}
        }
        Ok(positions.len())
    }


    /// Place many different blocks in one call: position `i` gets
    /// `palette[indices[i]]`. Equivalent to calling
    /// [`Self::set_block_from_string`] for each position in order, with each
    /// palette string parsed once and the bounds grown once. Simulated
    /// placement (`{simulate=true}`) is not supported here; use
    /// [`Self::set_blocks_from_string`]. Returns the number of positions written.
    pub fn set_blocks_indexed(
        &mut self,
        positions: &[(i32, i32, i32)],
        indices: &[u32],
        palette: &[&str],
    ) -> Result<usize, String> {
        if indices.len() != positions.len() {
            return Err(format!(
                "{} positions but {} palette indices",
                positions.len(),
                indices.len()
            ));
        }
        if let Some(&bad) = indices.iter().find(|&&i| i as usize >= palette.len()) {
            return Err(format!("palette index {bad} out of range (palette has {})", palette.len()));
        }
        let Some(&first) = positions.first() else {
            return Ok(0);
        };
        let mut parsed = Vec::with_capacity(palette.len());
        for block_string in palette {
            if Self::strip_simulate_tag(block_string)?.is_some() {
                return Err("simulated placement is not supported in an indexed batch".into());
            }
            parsed.push(Self::cached_block_string(&mut self.block_string_cache, block_string)?.clone());
        }

        let (mut min, mut max) = (first, first);
        for &(x, y, z) in &positions[1..] {
            min = (min.0.min(x), min.1.min(y), min.2.min(z));
            max = (max.0.max(x), max.1.max(y), max.2.max(z));
        }
        self.ensure_bounds(min, max);
        let region = &mut self.default_region;
        let region_indices: Vec<u32> = parsed
            .iter()
            .map(|(state, _)| region.get_or_insert_palette_by_state(state) as u32)
            .collect();
        let cells = positions.iter().zip(indices);
        region.fill_cells(cells.clone().map(|(&p, &i)| (p, region_indices[i as usize])));
        if parsed.iter().any(|(_, nbt)| nbt.is_some()) || !region.block_entities.is_empty() {
            for (&position, &i) in cells {
                match &parsed[i as usize] {
                    (state, Some(nbt)) => region.block_entities.set(
                        position,
                        BlockEntity {
                            id: state.name.as_str().into(),
                            position,
                            nbt: std::sync::Arc::clone(nbt),
                        },
                    ),
                    (_, None) => {
                        region.block_entities.discard(&position);
                    }
                }
            }
        }
        Ok(positions.len())
    }


    /// Write a parsed block string into `region`. Replacement is
    /// transactional with respect to block-entity state: a block string
    /// without NBT must not retain the previous entity. The NbtMap stays
    /// Arc-shared with the cache (copy-on-write via nbt_mut).
    #[inline]
    pub(super) fn write_parsed_block(
        region: &mut Region,
        (x, y, z): (i32, i32, i32),
        state: &BlockState,
        nbt: &Option<std::sync::Arc<NbtMap>>,
    ) -> bool {
        region.recenter_if_empty_unit((x, y, z));
        if !region.set_block(x, y, z, state) {
            return false;
        }
        match nbt {
            Some(nbt) => region.block_entities.set(
                (x, y, z),
                BlockEntity {
                    id: state.name.clone(),
                    position: (x, y, z),
                    nbt: std::sync::Arc::clone(nbt),
                },
            ),
            None if !region.block_entities.is_empty() => {
                region.block_entities.discard(&(x, y, z));
            }
            None => {}
        }
        true
    }


    pub fn set_block_from_string(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        block_string: &str,
    ) -> Result<bool, String> {
        // Fast path 1: 1-entry MRU hit skips `strip_simulate_tag` and
        // `FxHashMap` hashing altogether (simulated strings are never cached).
        if let Some((ref cached, ref state, ref nbt)) = self.last_block_string.0 {
            if cached == block_string {
                return Ok(Self::write_parsed_block(
                    &mut self.default_region,
                    (x, y, z),
                    state,
                    nbt,
                ));
            }
        }
        // Fast path 2: single-lookup hit in `block_string_cache` (no double
        // hash, no `contains("simulate=")` scan).
        if let Some((state, nbt)) = self.block_string_cache.get(block_string) {
            return Ok(Self::write_parsed_block(
                &mut self.default_region,
                (x, y, z),
                state,
                nbt,
            ));
        }

        // `{simulate=true}` runs the active local component relative to a
        // read-only environment halo. `{simulate=world}` is the explicit
        // opt-in that lets resulting changes update the entire schematic.
        if let Some((descriptor, full_world)) = Self::strip_simulate_tag(block_string)? {
            #[cfg(all(feature = "bridge", feature = "mc-tick"))]
            {
                let written = if full_world {
                    crate::bridge::mc_tick::simulate_placement_into_world(
                        self,
                        x,
                        y,
                        z,
                        &descriptor,
                    )
                } else {
                    crate::bridge::mc_tick::simulate_placement_into(self, x, y, z, &descriptor)
                }?;
                return Ok(written > 0);
            }
            #[cfg(not(all(feature = "bridge", feature = "mc-tick")))]
            {
                let _ = (descriptor, full_world);
                return Err(
                    "simulation tags need the tick engine — build with the `bridge` and \
                     `mc-tick` features (both part of `bridge-full`)"
                        .to_string(),
                );
            }
        }
        let (state, nbt) = Self::cached_block_string(&mut self.block_string_cache, block_string)?;
        self.last_block_string.0 = Some((block_string.to_string(), state.clone(), nbt.clone()));
        Ok(Self::write_parsed_block(
            &mut self.default_region,
            (x, y, z),
            state,
            nbt,
        ))
    }


    /// Detects and strips `{simulate=true}` (local) or `{simulate=world}`.
    ///
    /// Returns the block string without the tag when present, `None` when
    /// absent. The tag must stand alone in the braces — combining it with the
    /// other brace shorthands (`signal=`, `items=`) would need the engine to
    /// know about inventories mid-placement, and half-honouring a string is
    /// worse than refusing it.
    pub(super) fn strip_simulate_tag(block_string: &str) -> Result<Option<(String, bool)>, String> {
        // Nearly every block string has no simulate tag; reject those without
        // splitting the brace contents into a Vec.
        if !block_string.contains("simulate=") {
            return Ok(None);
        }
        let Some((head, tag)) = block_string.split_once('{') else {
            return Ok(None);
        };
        let Some(inner) = tag.strip_suffix('}') else {
            return Ok(None); // malformed braces are the ordinary parser's error to report
        };
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        let full_world = if parts.iter().any(|p| *p == "simulate=true") {
            false
        } else if parts.iter().any(|p| *p == "simulate=world") {
            true
        } else {
            return Ok(None);
        };
        if parts.len() > 1 {
            return Err(
                "simulate must be the only tag in the braces — set other NBT in a separate call"
                    .to_string(),
            );
        }
        Ok(Some((head.trim().to_string(), full_world)))
    }


    /// Parses a block string into its components (block state and optional NBT data)
    #[cfg(test)]
    pub(super) fn calculate_items_for_signal(signal_strength: u8) -> u32 {
        if signal_strength == 0 {
            return 0;
        }

        const BARREL_SLOTS: u32 = 27;
        const MAX_STACK: u32 = 64;
        const MAX_SIGNAL: u32 = 14;

        let calculated = ((BARREL_SLOTS * MAX_STACK) as f64 / MAX_SIGNAL as f64)
            * (signal_strength as f64 - 1.0);
        let items_needed = calculated.ceil() as u32;

        std::cmp::max(signal_strength as u32, items_needed)
    }


    /// Parse a block string into its components, handling special signal strength case
    pub fn parse_block_string(
        block_string: &str,
    ) -> Result<(BlockState, Option<HashMap<String, NbtValue>>), String> {
        Self::validate_block_string_delimiters(block_string)?;
        let (block_state_str, nbt_str) = match block_string.split_once('{') {
            Some((block_state, nbt)) => {
                let nbt = nbt
                    .strip_suffix('}')
                    .ok_or("Missing block entity closing brace")?;
                (block_state.trim(), Some(nbt))
            }
            None => (block_string.trim(), None),
        };

        // Parse block state
        let block_state = if block_state_str.contains('[') {
            let mut state_parts = block_state_str.splitn(2, '[');
            let block_name = state_parts.next().unwrap();
            let properties_str = state_parts
                .next()
                .ok_or("Missing properties closing bracket")?
                .strip_suffix(']')
                .ok_or("Missing properties closing bracket")?;

            let mut properties = Vec::new();
            for prop in properties_str.split(',') {
                let (key, value) = prop
                    .split_once('=')
                    .ok_or("Missing property key or value")?;
                let key = key.trim();
                let value = value.trim().trim_matches(|c| c == '\'' || c == '"');
                if key.is_empty() || value.is_empty() || value.contains('=') {
                    return Err("Malformed block property".to_string());
                }
                properties.push((SmolStr::from(key), SmolStr::from(value)));
            }

            BlockState::new(block_name.to_string()).with_properties(properties)
        } else {
            BlockState::new(block_state_str.to_string())
        };

        // Parse NBT data if present using enhanced parser
        let nbt_data = if let Some(nbt_str) = nbt_str {
            let parsed = crate::utils::parse_enhanced_nbt(block_state.get_name(), nbt_str)?;
            if parsed.is_empty() {
                None
            } else {
                Some(parsed)
            }
        } else {
            None
        };

        Ok((block_state, nbt_data))
    }


    pub(super) fn validate_block_string_delimiters(block_string: &str) -> Result<(), String> {
        let mut stack = Vec::new();
        let mut quote = None;
        let mut escaped = false;

        for c in block_string.chars() {
            if quote.is_some() && c == '\\' && !escaped {
                escaped = true;
                continue;
            }
            if matches!(c, '\'' | '"') && !escaped {
                match quote {
                    Some(active) if active == c => quote = None,
                    None => quote = Some(c),
                    _ => {}
                }
                continue;
            }
            if quote.is_none() {
                match (c, stack.last().copied()) {
                    ('[' | '{', _) => stack.push(c),
                    (']', Some('[')) | ('}', Some('{')) => {
                        stack.pop();
                    }
                    (']', _) => {
                        return Err("Unmatched or misordered ']' in block string".to_string());
                    }
                    ('}', _) => {
                        return Err("Unmatched or misordered '}' in block string".to_string());
                    }
                    _ => {}
                }
            }
            escaped = false;
        }

        if quote.is_some() {
            return Err("Unterminated quoted string in block string".to_string());
        }
        if !stack.is_empty() {
            return Err("Unclosed delimiter in block string".to_string());
        }
        Ok(())
    }

}
