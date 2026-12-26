mod block_entities;
mod blocks;
mod chunks;
mod io;
mod parsing;
mod regions;
pub(crate) mod state_cells;
mod transforms;

#[cfg(test)]
mod tests;

#[cfg(feature = "hdl")]
use crate::block_entity::BlockEntity;
use crate::block_position::BlockPosition;
use crate::definition_region::DefinitionRegion;
use crate::metadata::Metadata;
use crate::region::Region;
use crate::utils::NbtMap;
#[cfg(feature = "hdl")]
use crate::utils::NbtValue;
use crate::BlockState;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 1-entry MRU cache for `set_block_from_string` so repeated placements of the
/// same block string skip both `strip_simulate_tag` and `FxHashMap` hashing.
/// Clones as empty so `UniversalSchematic::clone` never pays extra allocations.
#[derive(Default)]
pub(super) struct BlockStringMru(Option<(String, BlockState, Option<std::sync::Arc<NbtMap>>)>);

impl Clone for BlockStringMru {
    fn clone(&self) -> Self {
        Self(None)
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct UniversalSchematic {
    pub metadata: Metadata,
    pub default_region: Region,
    pub other_regions: HashMap<String, Region>,
    pub default_region_name: String,
    #[serde(default = "HashMap::new")]
    pub definition_regions: HashMap<String, DefinitionRegion>,
    /// Full-block-string cache used by `set_block_from_string` to skip
    /// property and NBT parsing on repeated placements of the same string
    /// (e.g. filling 100k identical chests). The NbtMap is Arc-shared with
    /// every BlockEntity placed from it; `BlockEntity::nbt_mut` copies on
    /// write, so sharing is invisible to callers.
    #[serde(skip, default = "FxHashMap::default")]
    block_string_cache: FxHashMap<String, (BlockState, Option<std::sync::Arc<NbtMap>>)>,
    #[serde(skip, default)]
    last_block_string: BlockStringMru,
}

#[derive(Debug, Clone)]
pub struct ChunkIndices {
    pub chunk_x: i32,
    pub chunk_y: i32,
    pub chunk_z: i32,
    pub blocks: Vec<(BlockPosition, usize)>, // (position, palette_index)
}

#[derive(Debug, Clone)]
pub struct AllPalettes {
    pub default_palette: Vec<BlockState>,
    pub region_palettes: HashMap<String, Vec<BlockState>>,
}

pub enum ChunkLoadingStrategy {
    Default,
    DistanceToCamera(f32, f32, f32), // Camera position
    TopDown,
    BottomUp,
    CenterOutward,
    Random,
}
pub type SimpleBlockMapping = (&'static str, Vec<(&'static str, &'static str)>);


impl UniversalSchematic {
    pub fn new(name: String) -> Self {
        let default_region_name = "Main".to_string();
        UniversalSchematic {
            metadata: Metadata {
                name: Some(name),
                ..Metadata::default()
            },
            default_region: Region::new(default_region_name.clone(), (0, 0, 0), (1, 1, 1)),
            other_regions: HashMap::new(),
            default_region_name,
            definition_regions: HashMap::new(),
            block_string_cache: FxHashMap::default(),
            last_block_string: BlockStringMru::default(),
        }
    }


    /// Materialize a placed HDL circuit with its typed port contract.
    ///
    /// Cells, lever positions and probes retain their compiler coordinates,
    /// including negative positions. This copies the current build as authored.
    /// To save settled states and comparator strengths, simulate the build and call
    /// `hdl::verify::bake` on it before conversion (requires `mc-tick`).
    ///
    /// ```
    /// use nucleation::{hdl, UniversalSchematic};
    /// let text = ".inputs x\n.outputs y\n.names x y\n0 1\n";
    /// let pins = hdl::PortLayout::from([("x".into(),(0,0)), ("y".into(),(1,0))]);
    /// let design = hdl::compile_blif_with_layout(text, "inverter", &pins)?;
    /// let schematic = UniversalSchematic::from_hdl(&design)?;
    /// assert!(schematic.embedded_cell_contract()?.is_some());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(feature = "hdl")]
    pub fn from_hdl(circuit: &crate::hdl::Compiled) -> Result<Self, String> {
        let mut schematic = Self::new(circuit.name.clone());
        // Validate the common typed contract while retaining compiler-specific
        // fields such as the sequential clock and baked register state.
        let json = circuit.cell_contract_json();
        crate::io_contract::CellContract::from_json(&json)?;
        schematic.metadata.cell_contract = Some(json);
        let (min, max) = circuit.build.bounds();
        schematic.ensure_bounds(min, max);
        for (&(x, y, z), state) in &circuit.build.cells {
            if !schematic.set_block_from_string(x, y, z, state)? {
                return Err(format!("could not place HDL cell at ({x}, {y}, {z})"));
            }
        }
        for (&(x, y, z), &output) in &circuit.build.comparator_outputs {
            if output > 15
                || !schematic
                    .get_block(x, y, z)
                    .is_some_and(|b| b.name == "minecraft:comparator")
            {
                return Err(format!(
                    "invalid HDL comparator output {output} at ({x}, {y}, {z})"
                ));
            }
            let comparator = BlockEntity::new("minecraft:comparator".into(), (x, y, z))
                .with_nbt_data("OutputSignal".into(), NbtValue::Int(i32::from(output)));
            if !schematic.set_block_entity(BlockPosition { x, y, z }, comparator) {
                return Err(format!("could not store HDL comparator at ({x}, {y}, {z})"));
            }
        }
        Ok(schematic)
    }


    /// World coordinates of the cell that becomes local (0, 0, 0) when
    /// loaded by `nucleation::tick::from_schematic`. This accounts for both
    /// absolute Anvil coordinates and formats that rebase the schematic.
    ///
    /// Returns `None` if the source location is unknown or the translation
    /// would overflow. A paste offset alone cannot identify a world location.
    /// For reproducible measurements require a known origin or ask the
    /// provider for the original minimum corner.
    pub fn simulation_origin(&self) -> Option<(i32, i32, i32)> {
        self.metadata.world_position(self.get_bounding_box().min)
    }


    /// Convert this schematic's block states, block entities, and items to
    /// `target_data_version`, returning a [`LossReport`](crate::dataconverter::LossReport)
    /// describing any data loss (empty when lossless).
    ///
    /// The `from` version is `metadata.source_data_version` (captured by
    /// importers), falling back to `mc_version`, then the canonical version.
    /// Forward (`target >= from`) is faithful and lossless; reverse
    /// (`target < from`, i.e. saving for an older version) may approximate and
    /// reports every loss so callers can warn before writing. The metadata
    /// version fields are updated to `target` so a subsequent export stamps it.
    pub fn convert_to_data_version(
        &mut self,
        target_data_version: i32,
    ) -> crate::dataconverter::LossReport {
        use crate::dataconverter::{
            convert_schematic, convert_schematic_reverse, LossReport, CANONICAL_DATA_VERSION,
        };
        let from = self
            .metadata
            .source_data_version
            .or(self.metadata.mc_version)
            .unwrap_or(CANONICAL_DATA_VERSION);

        let report = if target_data_version == from {
            LossReport::default()
        } else if target_data_version > from {
            convert_schematic(self, from, target_data_version);
            LossReport::default()
        } else {
            convert_schematic_reverse(self, from, target_data_version)
        };

        self.metadata.mc_version = Some(target_data_version);
        self.metadata.source_data_version = Some(target_data_version);
        report
    }


    /// Forward-convert to the canonical (in-memory target) data version. A
    /// convenience for load-time normalization; lossless.
    pub fn convert_to_canonical(&mut self) {
        let _ = self.convert_to_data_version(crate::dataconverter::CANONICAL_DATA_VERSION);
    }


    pub fn clear_block_state_cache(&mut self) {
        self.block_string_cache.clear();
    }


    /// Get complex block-string cache statistics for debugging.
    pub fn cache_stats(&self) -> (usize, usize) {
        (
            self.block_string_cache.len(),
            self.block_string_cache.capacity(),
        )
    }

}

/// True for `minecraft:air` and its two variants (`cave_air`, `void_air`).
/// The single place bulk block queries and opacity checks agree on what
/// counts as air, so a schematic full of cave air tallies as empty rather
/// than as a wall of "cave_air" blocks.
pub fn is_air(name: &str) -> bool {
    crate::blockpedia::physics::is_air(name)
}

/// Wire climb blocker. This asks Java's redstone conductor predicate,
/// independent of light or render opacity. For an unregistered block we
/// conservatively avoid creating a diagonal connection through it.
pub(super) fn is_opaque(block: &BlockState) -> bool {
    block.physics().is_none_or(|state| state.redstone_conductor())
}
