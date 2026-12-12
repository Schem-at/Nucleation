//! Java structure files (`.nbt`), with a block-state palette and integer
//! palette references. Data-pack source `.snbt` uses a different block layout.

use super::error::Result;
use super::limits::{self, DecodeLimits};
use super::structure_snbt::{
    checked_bounds_dimensions, entity_entries, import_block_entity, import_entity_entry, int_list,
    int_vec3,
};
use super::{
    manager::{SchematicExporter, SchematicImporter},
    nbt_stream,
};
use crate::region::Region;
use crate::{block_position::BlockPosition, BlockState, UniversalSchematic};
use quartz_nbt::{NbtCompound, NbtList, NbtTag};

/// Format manager entry for binary Java structures.
pub struct StructureNbtFormat;

impl SchematicImporter for StructureNbtFormat {
    fn name(&self) -> String {
        "structure_nbt".into()
    }

    fn detect(&self, data: &[u8]) -> bool {
        self.detect_bounded(data, &DecodeLimits::default())
    }

    fn detect_bounded(&self, data: &[u8], limits: &DecodeLimits) -> bool {
        parse(data, limits).is_ok_and(|root| {
            root.contains_key("size")
                && root.contains_key("blocks")
                && (root.contains_key("palette") || root.contains_key("palettes"))
        })
    }

    fn read(&self, data: &[u8]) -> Result<UniversalSchematic> {
        from_structure_nbt(data)
    }

    fn read_bounded(&self, data: &[u8], limits: &DecodeLimits) -> Result<UniversalSchematic> {
        from_structure_nbt_bounded(data, limits)
    }
}

impl SchematicExporter for StructureNbtFormat {
    fn name(&self) -> String {
        "structure_nbt".into()
    }

    fn extensions(&self) -> Vec<String> {
        vec!["nbt".into()]
    }

    fn available_versions(&self) -> Vec<String> {
        vec![self.default_version()]
    }

    fn default_version(&self) -> String {
        "latest".into()
    }

    fn write(&self, schematic: &UniversalSchematic, version: Option<&str>) -> Result<Vec<u8>> {
        if !matches!(version, None | Some("latest")) {
            return Err("unsupported Java structure NBT version".into());
        }
        to_structure_nbt(schematic)
    }
}

fn parse(data: &[u8], limits: &DecodeLimits) -> Result<NbtCompound> {
    if data.starts_with(&[0x1f, 0x8b]) {
        return limits::parse_gzip_nbt(data, limits);
    }
    if data.len() > limits.max_decompressed_bytes {
        return Err("decompressed byte limit exceeded".into());
    }
    Ok(limits::parse_raw_nbt_map(data, crate::nbt::Endian::Big, limits)?.into_quartz_nbt())
}

/// Decode a gzipped or raw big-endian Java structure with default limits.
pub fn from_structure_nbt(data: &[u8]) -> Result<UniversalSchematic> {
    from_structure_nbt_bounded(data, &DecodeLimits::default())
}

/// Decode a Java structure with caller-supplied byte, NBT and volume limits.
/// Multiple alternative palettes require a selection and are refused.
pub fn from_structure_nbt_bounded(
    data: &[u8],
    limits: &DecodeLimits,
) -> Result<UniversalSchematic> {
    let root = parse(data, limits)?;
    let size = int_vec3(root.get::<_, &NbtList>("size")?, "size")?;
    let volume = limits.check_dimensions((size.0.into(), size.1.into(), size.2.into()))?;
    let palette = if root.contains_key("palettes") {
        let palettes = root.get::<_, &NbtList>("palettes")?;
        if palettes.len() != 1 || root.contains_key("palette") {
            return Err("Java structure requires exactly one palette".into());
        }
        palettes.get::<&NbtList>(0)?
    } else {
        root.get::<_, &NbtList>("palette")?
    };
    if palette.len() > limits.max_palette_entries {
        return Err("palette limit exceeded".into());
    }
    let states = palette
        .iter()
        .map(|entry| {
            let NbtTag::Compound(state) = entry else {
                return Err("Java structure palette entry must be a compound".to_owned());
            };
            BlockState::from_nbt(state)
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;

    let blocks = root.get::<_, &NbtList>("blocks")?;
    if blocks.len() > volume {
        return Err("more block entries than cells in Java structure".into());
    }
    let entities = if root.contains_key("entities") {
        Some(root.get::<_, &NbtList>("entities")?)
    } else {
        None
    };
    if entities.is_some_and(|list| list.len() > limits.max_entities) {
        return Err("entity limit exceeded".into());
    }

    let mut schematic = UniversalSchematic::new("Java structure".into());
    if root.contains_key("NucleationMetadata") {
        schematic.metadata = crate::metadata::Metadata::from_nbt(
            root.get::<_, &NbtCompound>("NucleationMetadata")?,
        )?;
    }
    if root.contains_key("DataVersion") {
        let version = root.get::<_, i32>("DataVersion")?;
        schematic.metadata.mc_version = Some(version);
        schematic.metadata.source_data_version = Some(version);
    }
    super::source::read(&mut schematic.metadata, &root)?;
    schematic.default_region =
        Region::try_new(schematic.default_region_name.clone(), (0, 0, 0), size)?;
    let mut block_entities = 0;
    for (i, entry) in blocks.iter().enumerate() {
        let NbtTag::Compound(block) = entry else {
            return Err(format!("Java structure blocks[{i}] must be a compound").into());
        };
        let pos = int_vec3(block.get::<_, &NbtList>("pos")?, "block pos")?;
        if !schematic.default_region.is_in_region(pos.0, pos.1, pos.2) {
            return Err(format!("Java structure block {pos:?} is outside {size:?}").into());
        }
        let id = block.get::<_, i32>("state")?;
        let state = states.get(id as usize).ok_or_else(|| {
            format!("Java structure blocks[{i}] references missing palette entry {id}")
        })?;
        schematic.set_block(pos.0, pos.1, pos.2, state);
        if block.contains_key("nbt") {
            block_entities += 1;
            if block_entities > limits.max_block_entities {
                return Err("block-entity limit exceeded".into());
            }
            import_block_entity(
                &mut schematic,
                block.get::<_, &NbtCompound>("nbt")?,
                pos,
                state,
            );
        }
    }
    if let Some(entities) = entities {
        for (index, entry) in entities.iter().enumerate() {
            let NbtTag::Compound(entry) = entry else {
                return Err(format!("Java structure entities[{index}] must be a compound").into());
            };
            import_entity_entry(&mut schematic, entry, index, false)?;
        }
    }
    limits.validate_schematic(&schematic)?;
    Ok(schematic)
}

/// Encode a gzip-compressed Java structure. Blocks and entity positions
/// are rebased to the minimum corner. NucleationSource records that corner
/// in world coordinates when known.
pub fn to_structure_nbt(schematic: &UniversalSchematic) -> Result<Vec<u8>> {
    let bounds = schematic.get_bounding_box();
    let size = checked_bounds_dimensions(bounds.min, bounds.max)?;
    let volume =
        DecodeLimits::default().check_dimensions((size.0.into(), size.1.into(), size.2.into()))?;
    let merged;
    let region = if schematic.other_regions.is_empty() {
        &schematic.default_region
    } else {
        merged = schematic.get_merged_region();
        &merged
    };
    let version = schematic
        .metadata
        .mc_version
        .or(schematic.metadata.source_data_version)
        .unwrap_or(crate::dataconverter::CANONICAL_DATA_VERSION);
    let palette = region
        .palette
        .iter()
        .map(|state| state.to_nbt_for_data_version(version))
        .collect::<Vec<_>>();
    let mut root = NbtCompound::new();
    root.insert("DataVersion", NbtTag::Int(version));
    root.insert("size", int_list(size));
    root.insert("palette", NbtTag::List(NbtList::from(palette)));
    root.insert("blocks", NbtTag::List(NbtList::new()));
    root.insert("entities", entity_entries(schematic, bounds.min));
    root.insert("NucleationMetadata", schematic.metadata.to_nbt());
    super::source::write(&schematic.metadata, &mut root, bounds.min)?;
    crate::nbt::canonicalize_compound(&mut root);
    let indices = region.dense_blocks();
    if indices.len() != volume || region.position != bounds.min {
        return Err("merged region disagrees with Java structure bounds".into());
    }
    super::gzip_nbt(&root, flate2::Compression::new(3), |path, w| {
        if path != ["blocks"] {
            return Ok(false);
        }
        nbt_stream::write_compound_list(
            w,
            volume,
            indices.iter().enumerate(),
            |w, (i, &state)| {
                let x = i as i32 % size.0;
                let z = (i as i32 / size.0) % size.2;
                let y = i as i32 / size.0 / size.2;
                let be = region.get_block_entity(BlockPosition {
                    x: x + bounds.min.0,
                    y: y + bounds.min.1,
                    z: z + bounds.min.2,
                });
                nbt_stream::write_structure_block(w, [x, y, z], state as i32, be)
            },
        )?;
        Ok(true)
    })
}
