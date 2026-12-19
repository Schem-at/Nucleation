use super::{BlockStringMru, UniversalSchematic};
use crate::definition_region::DefinitionRegion;
use crate::metadata::Metadata;
use crate::region::Region;
use quartz_nbt::{NbtCompound, NbtTag};
use rustc_hash::FxHashMap;
use std::collections::HashMap;

impl UniversalSchematic {
    pub fn get_json_string(&self) -> Result<String, String> {
        // Attempt to serialize the metadata
        let metadata_json = serde_json::to_string(&self.metadata).map_err(|e| {
            format!(
                "Failed to serialize 'metadata' in UniversalSchematic: {}",
                e
            )
        })?;

        // Create a temporary combined regions map for serialization
        let mut combined_regions = HashMap::new();
        combined_regions.insert(
            self.default_region_name.clone(),
            self.default_region.clone(),
        );
        combined_regions.extend(self.other_regions.clone());

        // Attempt to serialize the combined regions
        let regions_json = serde_json::to_string(&combined_regions)
            .map_err(|e| format!("Failed to serialize 'regions' in UniversalSchematic: {}", e))?;

        // Combine everything into a single JSON object manually
        let combined_json = format!(
            "{{\"metadata\":{},\"regions\":{}}}",
            metadata_json, regions_json
        );

        Ok(combined_json)
    }


    pub fn to_nbt(&self) -> NbtCompound {
        let mut root = NbtCompound::new();

        let mut metadata_tag = self.metadata.to_nbt();

        // Serialize definition regions to JSON string and store in Metadata
        if !self.definition_regions.is_empty() {
            if let NbtTag::Compound(ref mut metadata_compound) = metadata_tag {
                if let Ok(json) = serde_json::to_string(&self.definition_regions) {
                    metadata_compound.insert("NucleationDefinitions", NbtTag::String(json));
                }
            }
        }

        root.insert("Metadata", metadata_tag);

        // Create combined regions for NBT
        let mut regions_tag = NbtCompound::new();
        regions_tag.insert(&self.default_region_name, self.default_region.to_nbt());
        for (name, region) in &self.other_regions {
            regions_tag.insert(name, region.to_nbt());
        }
        root.insert("Regions", NbtTag::Compound(regions_tag));

        root.insert(
            "DefaultRegion",
            NbtTag::String(self.default_region_name.clone()),
        );

        root
    }


    pub fn from_nbt(nbt: NbtCompound) -> Result<Self, String> {
        let metadata_tag = nbt
            .get::<_, &NbtCompound>("Metadata")
            .map_err(|e| format!("Failed to get Metadata: {}", e))?;

        let metadata = Metadata::from_nbt(metadata_tag)?;

        // Try to parse definition regions from Metadata
        let mut definition_regions = HashMap::new();
        if let Ok(json) = metadata_tag.get::<_, &str>("NucleationDefinitions") {
            if let Ok(regions) = serde_json::from_str(json) {
                definition_regions = regions;
            }
        }

        let regions_tag = nbt
            .get::<_, &NbtCompound>("Regions")
            .map_err(|e| format!("Failed to get Regions: {}", e))?;

        let default_region_name = nbt
            .get::<_, &str>("DefaultRegion")
            .map_err(|e| format!("Failed to get DefaultRegion: {}", e))?
            .to_string();

        let mut default_region = None;
        let mut other_regions = HashMap::new();

        for (region_name, region_tag) in regions_tag.inner() {
            if let NbtTag::Compound(region_compound) = region_tag {
                let region = Region::from_nbt(&region_compound.clone())?;
                if region_name == &default_region_name {
                    default_region = Some(region);
                } else {
                    other_regions.insert(region_name.to_string(), region);
                }
            }
        }

        let default_region = default_region.ok_or("Default region not found in NBT")?;

        Ok(UniversalSchematic {
            metadata,
            default_region,
            other_regions,
            default_region_name,
            definition_regions,
            block_string_cache: FxHashMap::default(),
            last_block_string: BlockStringMru::default(),
        })
    }


    pub fn to_schematic(&self) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        Ok(crate::formats::schematic::to_schematic(self)?)
    }


    pub fn from_schematic(data: &[u8]) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(crate::formats::schematic::from_schematic(data)?)
    }


    pub fn import_insign_regions(&mut self) -> Result<(), String> {
        let json_value = crate::insign::compile_schematic_insign(self)
            .map_err(|e| format!("Insign compilation error: {}", e))?;

        if let Some(regions_map) = json_value.as_object() {
            for (name, data) in regions_map {
                let mut def_region = DefinitionRegion::new();

                // Parse bounding boxes
                if let Some(boxes) = data.get("bounding_boxes").and_then(|v| v.as_array()) {
                    for bbox_json in boxes {
                        if let Some(coords) = bbox_json.as_array() {
                            if coords.len() >= 2 {
                                let min_arr = coords[0].as_array();
                                let max_arr = coords[1].as_array();

                                if let (Some(min), Some(max)) = (min_arr, max_arr) {
                                    if min.len() == 3 && max.len() == 3 {
                                        let min_tuple = (
                                            min[0].as_i64().unwrap_or(0) as i32,
                                            min[1].as_i64().unwrap_or(0) as i32,
                                            min[2].as_i64().unwrap_or(0) as i32,
                                        );
                                        let max_tuple = (
                                            max[0].as_i64().unwrap_or(0) as i32,
                                            max[1].as_i64().unwrap_or(0) as i32,
                                            max[2].as_i64().unwrap_or(0) as i32,
                                        );
                                        def_region.add_bounds(min_tuple, max_tuple);
                                    }
                                }
                            }
                        }
                    }
                }

                // Parse metadata
                if let Some(meta) = data.get("metadata").and_then(|v| v.as_object()) {
                    for (key, value) in meta {
                        // Convert value to string
                        let val_str = match value {
                            serde_json::Value::String(s) => s.clone(),
                            serde_json::Value::Number(n) => n.to_string(),
                            serde_json::Value::Bool(b) => b.to_string(),
                            _ => value.to_string(),
                        };
                        def_region.set_metadata(key, val_str);
                    }
                }

                self.definition_regions.insert(name.clone(), def_region);
            }
        }

        Ok(())
    }


    /// Embed a [`CellContract`](crate::io_contract::CellContract) in this
    /// schematic's metadata. The contract is carried through `.schem`
    /// save/open (`NucleationCellContract` in the `Metadata` compound) and
    /// autodetected on open — schematic + contract = one self-describing
    /// typed cell.
    pub fn set_cell_contract(
        &mut self,
        contract: &crate::io_contract::CellContract,
    ) -> Result<(), String> {
        self.metadata.cell_contract = Some(contract.to_json()?);
        Ok(())
    }


    /// Embed a cell contract given as JSON, validating it parses as a real
    /// [`CellContract`](crate::io_contract::CellContract) first.
    pub fn set_cell_contract_json(&mut self, json: &str) -> Result<(), String> {
        let contract = crate::io_contract::CellContract::from_json(json)?;
        self.set_cell_contract(&contract)
    }


    /// The contract embedded in this schematic's metadata, if any.
    /// Errors only when an embedded string exists but is not a valid
    /// contract (a corrupt embed should be loud, not silently absent).
    pub fn embedded_cell_contract(
        &self,
    ) -> Result<Option<crate::io_contract::CellContract>, String> {
        match &self.metadata.cell_contract {
            None => Ok(None),
            Some(json) => crate::io_contract::CellContract::from_json(json)
                .map(Some)
                .map_err(|e| format!("embedded cell contract is invalid: {e}")),
        }
    }


    /// Resolve this schematic's cell contract from its sources, in strict
    /// precedence: embedded metadata (which `set_cell_contract` — the
    /// explicit API — writes) over Insign signs. Returns the winning
    /// contract plus loud warnings for any conflict between sources
    /// (never a silent pick). `Ok(None)` = no source defines a contract.
    ///
    /// The Insign-derived source needs the `simulation` feature (the
    /// sign → IoLayout compiler lives there); without it only the embedded
    /// source is consulted.
    pub fn resolve_cell_contract(
        &self,
    ) -> Result<Option<(crate::io_contract::CellContract, Vec<String>)>, String> {
        let embedded = self.embedded_cell_contract()?;
        let mut warnings = Vec::new();

        #[cfg(feature = "simulation")]
        let insign = self.cell_contract_from_insign(&mut warnings);
        #[cfg(not(feature = "simulation"))]
        let insign: Option<crate::io_contract::CellContract> = None;

        match (embedded, insign) {
            (Some(embedded), Some(signs)) => {
                if embedded != signs {
                    warnings.push(format!(
                        "cell contract conflict: embedded metadata (cell `{}`, {} inputs, {} \
                         outputs) disagrees with Insign signs (cell `{}`, {} inputs, {} \
                         outputs); using the embedded contract",
                        embedded.name,
                        embedded.io.inputs.len(),
                        embedded.io.outputs.len(),
                        signs.name,
                        signs.io.inputs.len(),
                        signs.io.outputs.len(),
                    ));
                }
                Ok(Some((embedded, warnings)))
            }
            (Some(embedded), None) => Ok(Some((embedded, warnings))),
            (None, Some(signs)) => Ok(Some((signs, warnings))),
            (None, None) => Ok(None),
        }
    }


    /// Derive a contract from the schematic's Insign signs (`#$global`
    /// cell header + `io.*` regions), or `None` when the signs define no
    /// contract. Parse problems are reported as warnings, not errors: a
    /// build with unrelated signs must still open.
    #[cfg(feature = "simulation")]
    fn cell_contract_from_insign(
        &self,
        warnings: &mut Vec<String>,
    ) -> Option<crate::io_contract::CellContract> {
        let signs: Vec<([i32; 3], String)> = crate::insign::extract_signs(self)
            .into_iter()
            .map(|s| (s.pos, s.text))
            .collect();
        if signs.is_empty() {
            return None;
        }
        let header = match crate::io_contract::insign_ext::parse_cell_header(&signs) {
            Ok(h) => h,
            Err(e) => {
                warnings.push(format!("Insign cell header did not parse: {e}"));
                None
            }
        };
        let layout =
            match crate::simulation::typed_executor::parse_io_layout_from_insign(&signs, self) {
                Ok(builder) => {
                    let layout = builder.build();
                    (!layout.inputs.is_empty() || !layout.outputs.is_empty()).then_some(layout)
                }
                Err(e) => {
                    warnings.push(format!("Insign io.* regions did not parse: {e}"));
                    None
                }
            };
        let layout = layout?;
        let name = header
            .as_ref()
            .map(|h| h.name.clone())
            .or_else(|| self.metadata.name.clone())
            .unwrap_or_else(|| "cell".to_string());
        let mut contract = crate::io_contract::CellContract::new(name, layout);
        contract.version = header.and_then(|h| h.version);
        Some(contract)
    }

}
