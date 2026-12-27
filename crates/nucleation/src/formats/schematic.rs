use rustc_hash::FxHashMap;
use smol_str::SmolStr;
use std::collections::HashMap;
use std::fmt;
#[cfg(test)]
use std::io::BufReader;
#[cfg(test)]
use std::io::Read;

use super::nbt_stream;
use crate::block_entity::BlockEntity;
use crate::entity::Entity;
use crate::formats::error::Result;
use crate::region::Region;
use crate::{BlockState, UniversalSchematic};
use crate::nbt::{NbtMap, NbtValue};
#[cfg(test)]
use flate2::read::GzDecoder;
#[cfg(test)]
use flate2::write::GzEncoder;
use flate2::Compression;
#[cfg(test)]
use quartz_nbt::io::{read_nbt, Flavor};
use quartz_nbt::{NbtCompound, NbtList, NbtTag};

// enum for versions of schematics
#[derive(Debug, Clone, Copy)]
pub enum SchematicVersion {
    V2,
    V3,
}

impl SchematicVersion {
    pub fn as_str(&self) -> &str {
        match self {
            SchematicVersion::V2 => "v2",
            SchematicVersion::V3 => "v3",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(version: &str) -> Option<SchematicVersion> {
        match version {
            "v2" => Some(SchematicVersion::V2),
            "v3" => Some(SchematicVersion::V3),
            _ => None,
        }
    }

    pub fn get_default() -> SchematicVersion {
        SchematicVersion::V3
    }

    pub fn get_all() -> Vec<SchematicVersion> {
        vec![SchematicVersion::V2, SchematicVersion::V3]
    }
}
impl fmt::Display for SchematicVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

pub fn is_schematic(data: &[u8]) -> bool {
    is_schematic_bounded(data, &crate::formats::limits::DecodeLimits::default())
}

pub fn is_schematic_bounded(
    data: &[u8],
    limits: &crate::formats::limits::DecodeLimits,
) -> bool {
    let root = match crate::formats::limits::parse_gzip_nbt_header(data, limits, 2) {
        Ok(result) => result,
        Err(_) => return false,
    };

    let schem = match root.get("Schematic") {
        Some(NbtValue::Compound(c)) => c,
        _ => &root,
    };

    let version = schem.get("Version").and_then(NbtValue::as_i32);
    let Some(version) = version else {
        return matches!(schem.get("Blocks"), Some(NbtValue::Compound(_)));
    };

    if version == 3 {
        return matches!(schem.get("Blocks"), Some(NbtValue::Compound(_)));
    }

    matches!(schem.get("DataVersion"), Some(NbtValue::Int(_)))
        && matches!(schem.get("Width"), Some(NbtValue::Short(_)))
        && matches!(schem.get("Height"), Some(NbtValue::Short(_)))
        && matches!(schem.get("Length"), Some(NbtValue::Short(_)))
        && matches!(schem.get("BlockData"), Some(NbtValue::ByteArray(_)))
}

/// Default compression level for schematic serialization.
/// Level 3 balances speed (~2x faster than L6) with size (~15% larger than L6).
const DEFAULT_COMPRESSION: Compression = Compression::new(3);

// Default function uses v3 format
pub fn to_schematic(schematic: &UniversalSchematic) -> Result<Vec<u8>> {
    to_schematic_version(schematic, SchematicVersion::get_default())
}

pub fn to_schematic_version(
    schematic: &UniversalSchematic,
    version: SchematicVersion,
) -> Result<Vec<u8>> {
    to_schematic_with_options(schematic, version, DEFAULT_COMPRESSION)
}

pub fn to_schematic_with_options(
    schematic: &UniversalSchematic,
    version: SchematicVersion,
    compression: Compression,
) -> Result<Vec<u8>> {
    match version {
        SchematicVersion::V2 => to_schematic_v2(schematic, compression),
        SchematicVersion::V3 => to_schematic_v3(schematic, compression),
    }
}

// Version 3 format (recommended)
fn to_schematic_v3(schematic: &UniversalSchematic, compression: Compression) -> Result<Vec<u8>> {
    let mut schematic_data = NbtCompound::new();

    // Version 3 format
    schematic_data.insert("Version", NbtTag::Int(3));
    schematic_data.insert(
        "DataVersion",
        NbtTag::Int(
            schematic
                .metadata
                .mc_version
                .or(schematic.metadata.source_data_version)
                .unwrap_or(1343),
        ),
    );

    // Borrow the common single, already-compact region. Only allocate for
    // actual multi-region merging or when empty padding must be removed.
    let merged_region_storage;
    let merged_region = if schematic.other_regions.is_empty() {
        &schematic.default_region
    } else {
        merged_region_storage = schematic.get_merged_region();
        &merged_region_storage
    };
    let compact_region_storage;
    let compact_region = if merged_region.is_content_compact() {
        merged_region
    } else {
        compact_region_storage = merged_region.to_compact();
        &compact_region_storage
    };

    let (width, height, length) = compact_region.get_dimensions();
    let offset_pos = compact_region.position;

    schematic_data.insert("Width", NbtTag::Short((width as i16).abs()));
    schematic_data.insert("Height", NbtTag::Short((height as i16).abs()));
    schematic_data.insert("Length", NbtTag::Short((length as i16).abs()));

    // Set offset to the minimum position of the compact region
    let offset = vec![offset_pos.0, offset_pos.1, offset_pos.2];
    schematic_data.insert("Offset", NbtTag::IntArray(offset));

    // Create the Blocks container (required in v3)
    let mut blocks_container = NbtCompound::new();

    // Create clean palette and mapping from compact region
    let (palette_nbt, palette_mapping, max_mapped_id) =
        convert_palette_with_mapping(&compact_region.palette);

    // Store palette size before moving palette_nbt
    let _palette_size = palette_nbt.len();
    blocks_container.insert("Palette", palette_nbt);

    // Block data is streamed directly from `compact_region` rows in `gzip_nbt`
    // below, avoiding a volume-sized dense `Vec<u32>` + `Vec<u8>` buffer.
    blocks_container.insert("Data", NbtTag::ByteArray(Vec::new()));

    // Block entities are streamed into this list by `gzip_nbt` below.
    blocks_container.insert("BlockEntities", NbtTag::List(NbtList::new()));

    // Entities are stored at root (Schematic) level in v3 per Sponge spec.
    let entities = convert_entities_v3(compact_region);

    // Add the Blocks container to schematic data
    schematic_data.insert("Blocks", NbtTag::Compound(blocks_container));

    schematic_data.insert("Entities", NbtTag::List(entities));

    // Add metadata
    let mut metadata_tag = schematic.metadata.to_nbt();
    if let NbtTag::Compound(metadata) = &mut metadata_tag {
        super::source::write(&schematic.metadata, metadata, offset_pos)?;
    }
    if !schematic.definition_regions.is_empty() {
        if let NbtTag::Compound(ref mut metadata_compound) = metadata_tag {
            if let Ok(json) = serde_json::to_string(&schematic.definition_regions) {
                metadata_compound.insert("NucleationDefinitions", NbtTag::String(json));
            }
        }
    }
    // The embedded cell contract, beside NucleationDefinitions: a saved cell
    // is one artifact, schematic + contract, autodetected on open.
    if let Some(contract) = &schematic.metadata.cell_contract {
        if let NbtTag::Compound(ref mut metadata_compound) = metadata_tag {
            metadata_compound.insert("NucleationCellContract", NbtTag::String(contract.clone()));
        }
    }
    schematic_data.insert("Metadata", metadata_tag);

    // Create the proper root structure with "Schematic" tag
    let mut root = NbtCompound::new();
    root.insert("Schematic", NbtTag::Compound(schematic_data));

    // The test the build carries, at the root beside `Schematic` — the same
    // placement and reasoning as the `.litematic` writer: Sponge readers walk
    // the `Schematic` compound and ignore unknown root tags, so this survives
    // other tools, and it cannot be silently dropped by a Metadata rebuild.
    if let Some(spec) = &schematic.metadata.embedded_test {
        let mut test = NbtCompound::new();
        test.insert("Format", NbtTag::Int(super::NUCLEATION_TEST_FORMAT));
        test.insert("Spec", NbtTag::String(spec.clone()));
        root.insert("NucleationTest", NbtTag::Compound(test));
    }

    crate::nbt::canonicalize_compound(&mut root);
    let data_version = schematic.metadata.mc_version;
    super::gzip_nbt(&root, compression, |path, w| {
        if path == ["Schematic", "Blocks", "Data"] {
            stream_sponge_block_data(w, compact_region, Some(&palette_mapping), max_mapped_id)?;
            return Ok(true);
        }
        if path != ["Schematic", "Blocks", "BlockEntities"] {
            return Ok(false);
        }
        write_block_entities(w, compact_region, |w, be, pos| {
            nbt_stream::write_block_entity_v3(w, be, pos, data_version)
        })?;
        Ok(true)
    })
}

// Version 2 format (legacy compatibility)
fn to_schematic_v2(schematic: &UniversalSchematic, compression: Compression) -> Result<Vec<u8>> {
    let mut schematic_data = NbtCompound::new();

    schematic_data.insert("Version", NbtTag::Int(2)); // Schematic format version 2
    schematic_data.insert(
        "DataVersion",
        NbtTag::Int(
            schematic
                .metadata
                .mc_version
                .or(schematic.metadata.source_data_version)
                .unwrap_or(1343),
        ),
    );

    let merged_region_storage;
    let merged_region = if schematic.other_regions.is_empty() {
        &schematic.default_region
    } else {
        merged_region_storage = schematic.get_merged_region();
        &merged_region_storage
    };
    let compact_region_storage;
    let compact_region = if merged_region.is_content_compact() {
        merged_region
    } else {
        compact_region_storage = merged_region.to_compact();
        &compact_region_storage
    };

    let (width, height, length) = compact_region.get_dimensions();
    let offset_pos = compact_region.position;

    schematic_data.insert("Width", NbtTag::Short((width as i16).abs()));
    schematic_data.insert("Height", NbtTag::Short((height as i16).abs()));
    schematic_data.insert("Length", NbtTag::Short((length as i16).abs()));

    schematic_data.insert("Size", NbtTag::IntArray(vec![width, height, length]));

    // Set offset to the minimum position of the compact region
    let offset = vec![offset_pos.0, offset_pos.1, offset_pos.2];
    schematic_data.insert("Offset", NbtTag::IntArray(offset));

    let (palette_nbt, max_id) = convert_palette_v2(&compact_region.palette);
    schematic_data.insert("Palette", palette_nbt);
    schematic_data.insert("PaletteMax", max_id + 1);

    // BlockData is streamed directly from `compact_region` rows in `gzip_nbt`.
    schematic_data.insert("BlockData", NbtTag::ByteArray(Vec::new()));

    // Block entities are streamed into this list by `gzip_nbt` below.
    let entities = convert_entities_v2(compact_region);

    schematic_data.insert("BlockEntities", NbtTag::List(NbtList::new()));
    schematic_data.insert("Entities", NbtTag::List(entities));

    // Add metadata
    let mut metadata_tag = schematic.metadata.to_nbt();
    if let NbtTag::Compound(metadata) = &mut metadata_tag {
        super::source::write(&schematic.metadata, metadata, offset_pos)?;
    }
    if !schematic.definition_regions.is_empty() {
        if let NbtTag::Compound(ref mut metadata_compound) = metadata_tag {
            if let Ok(json) = serde_json::to_string(&schematic.definition_regions) {
                metadata_compound.insert("NucleationDefinitions", NbtTag::String(json));
            }
        }
    }
    // The embedded cell contract, beside NucleationDefinitions: a saved cell
    // is one artifact, schematic + contract, autodetected on open.
    if let Some(contract) = &schematic.metadata.cell_contract {
        if let NbtTag::Compound(ref mut metadata_compound) = metadata_tag {
            metadata_compound.insert("NucleationCellContract", NbtTag::String(contract.clone()));
        }
    }
    schematic_data.insert("Metadata", metadata_tag);

    // Create the proper root structure with "Schematic" tag
    let mut root = NbtCompound::new();
    root.insert("Schematic", NbtTag::Compound(schematic_data));

    // The test the build carries, at the root beside `Schematic` — the same
    // placement and reasoning as the `.litematic` writer: Sponge readers walk
    // the `Schematic` compound and ignore unknown root tags, so this survives
    // other tools, and it cannot be silently dropped by a Metadata rebuild.
    if let Some(spec) = &schematic.metadata.embedded_test {
        let mut test = NbtCompound::new();
        test.insert("Format", NbtTag::Int(super::NUCLEATION_TEST_FORMAT));
        test.insert("Spec", NbtTag::String(spec.clone()));
        root.insert("NucleationTest", NbtTag::Compound(test));
    }

    crate::nbt::canonicalize_compound(&mut root);
    let max_v2_id = compact_region.palette.len().saturating_sub(1) as i32;
    super::gzip_nbt(&root, compression, |path, w| {
        if path == ["Schematic", "BlockData"] {
            stream_sponge_block_data(w, compact_region, None, max_v2_id)?;
            return Ok(true);
        }
        if path != ["Schematic", "BlockEntities"] {
            return Ok(false);
        }
        write_block_entities(w, compact_region, nbt_stream::write_block_entity_v2)?;
        Ok(true)
    })
}

// Palette conversion for v3 (creates clean sequential indices)
#[cfg(test)]
fn convert_palette(palette: &[BlockState]) -> (NbtCompound, i32) {
    let (nbt_palette, _, _) = convert_palette_with_mapping(palette);
    let max_id = nbt_palette.len() as i32 - 1;
    (nbt_palette, max_id)
}

// Helper function that returns palette, index mapping, and max assigned palette id.
fn convert_palette_with_mapping(palette: &[BlockState]) -> (NbtCompound, Vec<i32>, i32) {
    let mut nbt_palette = NbtCompound::new();
    let mut seen: FxHashMap<String, i32> =
        FxHashMap::with_capacity_and_hasher(palette.len() + 1, Default::default());
    let mut mapping = vec![0i32; palette.len()]; // Default all to air (index 0)

    // Always start with air at index 0
    nbt_palette.insert("minecraft:air", NbtTag::Int(0));
    seen.insert("minecraft:air".to_string(), 0);
    let mut next_id = 1;

    for (original_id, block_state) in palette.iter().enumerate() {
        // Handle invalid or unknown blocks by mapping them to air
        if block_state.name.is_empty() || block_state.name == "minecraft:unknown" {
            mapping[original_id] = 0; // Map to air
            continue;
        }

        // If it's already air, map to index 0
        if block_state.name == "minecraft:air" {
            mapping[original_id] = 0;
            continue;
        }

        let key: String = if block_state.properties.is_empty() {
            block_state.name.to_string()
        } else {
            format!(
                "{}[{}]",
                block_state.name,
                block_state
                    .properties
                    .iter()
                    .map(|(k, v)| format!("{}={}", k, v))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };

        let assigned_id = if let Some(&id) = seen.get(&key) {
            id
        } else {
            let id = next_id;
            next_id += 1;
            nbt_palette.insert(&key, NbtTag::Int(id));
            seen.insert(key, id);
            id
        };

        mapping[original_id] = assigned_id;
    }

    (nbt_palette, mapping, next_id - 1)
}

// Palette conversion for v2 (legacy behavior with air at index 0)
fn convert_palette_v2(palette: &[BlockState]) -> (NbtCompound, i32) {
    let mut nbt_palette = NbtCompound::new();
    let mut max_id = 0;

    // Always ensure air is at index 0
    nbt_palette.insert("minecraft:air", NbtTag::Int(0));

    let mut next_id = 1; // Start at 1 since air is at 0

    for block_state in palette.iter() {
        if block_state.name == "minecraft:air" {
            continue; // Skip air blocks as we already added it at index 0
        }

        let key: String = if block_state.properties.is_empty() {
            block_state.name.to_string()
        } else {
            format!(
                "{}[{}]",
                block_state.name,
                block_state
                    .properties
                    .iter()
                    .map(|(k, v)| format!("{}={}", k, v))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        };

        nbt_palette.insert(&key, NbtTag::Int(next_id));
        max_id = max_id.max(next_id);
        next_id += 1;
    }

    (nbt_palette, max_id)
}
pub fn from_schematic(data: &[u8]) -> Result<UniversalSchematic> {
    from_schematic_bounded(data, &crate::formats::limits::DecodeLimits::default())
}

pub fn from_schematic_bounded(
    data: &[u8],
    limits: &crate::formats::limits::DecodeLimits,
) -> Result<UniversalSchematic> {
    // Inline small/medium BlockData (<= 8 MiB) in one pass; skip multi-megabyte
    // BlockData here and stream it directly from GzDecoder into 16³ chunks below
    // so decoding a 56M–300M block schematic never buffers a huge Vec<i8>.
    const MAX_INLINE_BLOCK_DATA: usize = 8 * 1024 * 1024;
    let (mut raw, skipped_large_bytes) =
        crate::formats::limits::parse_gzip_nbt_map_skip_large_bytes(
            data,
            limits,
            MAX_INLINE_BLOCK_DATA,
        )?;
    let raw_block_entities = take_raw_block_entities(&mut raw);
    let raw_block_data = take_raw_block_data(&mut raw);
    let root = raw.into_quartz_nbt();

    let schem = root.get::<_, &NbtCompound>("Schematic").unwrap_or(&root);
    let schem_version = schem.get::<_, i32>("Version")?;

    // The test the build carries, if any. On the *outer* root, beside
    // `Schematic` — see the writer for why. An unknown `Format` is read
    // anyway: the descriptor is JSON and the runner reports what it cannot
    // parse, which beats a file that silently claims to have no test.
    let embedded_test = root
        .get::<_, &NbtCompound>("NucleationTest")
        .ok()
        .and_then(|test| test.get::<_, &str>("Spec").ok().map(String::from));

    let mut definition_regions = HashMap::new();

    // The full Metadata compound, not just Name: our own writer emits Author
    // and Description there (and the Sponge v2/v3 spec puts them there), so
    // dropping them on read made `.litematic -> .schem` lose attribution.
    let mut file_metadata = crate::metadata::Metadata::default();
    let mut cell_contract = None;
    if let Ok(metadata) = schem.get::<_, &NbtCompound>("Metadata") {
        if let Ok(json) = metadata.get::<_, &str>("NucleationDefinitions") {
            if let Ok(regions) = serde_json::from_str(json) {
                definition_regions = regions;
            }
        }
        if let Ok(json) = metadata.get::<_, &str>("NucleationCellContract") {
            cell_contract = Some(json.to_string());
        }
        if let Ok(parsed) = crate::metadata::Metadata::from_nbt(metadata) {
            file_metadata = parsed;
        }
    }
    let name = file_metadata
        .name
        .clone()
        .unwrap_or_else(|| "Unnamed".to_string());

    let mc_version = schem.get::<_, i32>("DataVersion").ok();

    let mut schematic = UniversalSchematic::new(name.clone());
    schematic.metadata = file_metadata;
    schematic.metadata.name = Some(name);
    schematic.definition_regions = definition_regions;
    schematic.metadata.embedded_test = embedded_test;
    schematic.metadata.cell_contract = cell_contract;
    // The root DataVersion is authoritative when present; a Metadata-carried
    // mc_version (our own writer emits one) fills in otherwise.
    schematic.metadata.mc_version = mc_version.or(schematic.metadata.mc_version);
    // The Sponge `DataVersion` is the file's source version for conversion.
    schematic.metadata.source_data_version = mc_version;
    if let Ok(metadata) = schem.get::<_, &NbtCompound>("Metadata") {
        super::source::read(&mut schematic.metadata, metadata)?;
        if schematic.metadata.world_position((0, 0, 0)).is_none() {
            schematic.metadata.source_origin = worldedit_origin(schem, metadata, schem_version);
        }
    }

    let width = schem.get::<_, i16>("Width")? as u32;
    let height = schem.get::<_, i16>("Height")? as u32;
    let length = schem.get::<_, i16>("Length")? as u32;
    limits.check_dimensions((i64::from(width), i64::from(height), i64::from(length)))?;

    let block_container = if schem_version == 2 {
        schem
    } else {
        schem.get::<_, &NbtCompound>("Blocks")?
    };

    let palette_len = block_container.get::<_, &NbtCompound>("Palette")?.len();
    if palette_len > limits.max_palette_entries {
        return Err("palette limit exceeded".into());
    }
    if raw_block_entities.len() > limits.max_block_entities {
        return Err("block-entity limit exceeded".into());
    }
    if schem
        .get::<_, &NbtList>("Entities")
        .is_ok_and(|values| values.len() > limits.max_entities)
    {
        return Err("entity limit exceeded".into());
    }

    let block_palette = parse_block_palette(block_container, limits.max_palette_entries)?;

    let mut region = Region::new("Main".to_string(), (0, 0, 0), (1, 1, 1));
    let background = block_palette
        .iter()
        .position(|b| b.name == "minecraft:air")
        .map_or(0, |i| i as u32);
    let bounds = crate::bounding_box::BoundingBox::from_position_and_size(
        (0, 0, 0),
        (width as i32, height as i32, length as i32),
    );
    let storage = if skipped_large_bytes {
        drop(raw_block_data);
        let targets: &[&[&str]] = if schem_version == 2 {
            &[&["Schematic", "BlockData"], &["BlockData"]]
        } else {
            &[&["Schematic", "Blocks", "Data"], &["Blocks", "Data"]]
        };
        let (mut reader, byte_len) =
            crate::formats::limits::open_gzip_nbt_byte_array(data, limits, targets)?;
        crate::region_storage::Storage::from_sponge_varint_reader(
            bounds,
            &mut reader,
            byte_len,
            block_palette.len(),
            background,
        )
        .map_err(crate::formats::error::FormatError::Parse)?
    } else {
        let raw_block_data = raw_block_data.ok_or_else(|| {
            crate::formats::error::FormatError::Parse("Missing BlockData/Data".into())
        })?;
        let s = crate::region_storage::Storage::from_sponge_varints(
            bounds,
            &raw_block_data,
            block_palette.len(),
            background,
        )
        .map_err(crate::formats::error::FormatError::Parse)?;
        drop(raw_block_data);
        s
    };

    region.palette = block_palette;
    region.set_built_storage((0, 0, 0), (width as i32, height as i32, length as i32), storage);

    // Rebuild caches after directly setting palette and blocks
    // (`set_built_storage` already rebuilt `cached_air_index`).
    region.rebuild_palette_index();
    region.rescan_content();

    let block_entities = block_entities_from_raw(raw_block_entities, schem_version)?;
    for block_entity in block_entities {
        region.add_block_entity(block_entity);
    }

    let mut entities = parse_entities(schem, schem_version)?;
    if schem_version == 2 {
        shift_world_space_entities(schem, (width, height, length), &mut entities);
    }
    for entity in entities {
        region.add_entity(entity);
    }

    schematic.add_region(region);
    limits.validate_schematic(&schematic)?;
    Ok(schematic)
}

// Sponge Schematic spec: block entity positions are relative to [0,0,0] of the
// schematic (without the offset applied), so the region position is subtracted.
fn write_block_entities<W: std::io::Write>(
    w: &mut W,
    region: &Region,
    mut write: impl FnMut(&mut W, &BlockEntity, [i32; 3]) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let origin = region.position;
    nbt_stream::write_compound_list(
        w,
        region.block_entities.len(),
        region.block_entities.iter(),
        |w, (pos, be)| {
            write(
                w,
                be,
                [pos.0 - origin.0, pos.1 - origin.1, pos.2 - origin.2],
            )
        },
    )
}

// Sponge Schematic spec: entity positions are relative to [0,0,0] of the
// schematic (without the offset applied). We subtract the region position.

fn sponge_entity_id(entity: &Entity) -> String {
    if entity.id.contains(':') {
        entity.id.clone()
    } else {
        format!("minecraft:{}", entity.id)
    }
}

// Vanilla MC chunk-format entity NBT, with Pos rewritten to be relative to
// the schematic origin and with Motion/Rotation defaults filled in (real
// loaders like WorldEdit reject entities missing these fields).
fn vanilla_entity_nbt(entity: &Entity, origin: (i32, i32, i32)) -> NbtCompound {
    let NbtTag::Compound(mut nbt) = entity.relative_nbt(origin) else {
        unreachable!("entity NBT is always a compound");
    };

    if !nbt.inner().contains_key("Motion") {
        let motion = NbtList::from(vec![
            NbtTag::Double(0.0),
            NbtTag::Double(0.0),
            NbtTag::Double(0.0),
        ]);
        nbt.insert("Motion", NbtTag::List(motion));
    }
    if !nbt.inner().contains_key("Rotation") {
        let rotation = NbtList::from(vec![NbtTag::Float(0.0), NbtTag::Float(0.0)]);
        nbt.insert("Rotation", NbtTag::List(rotation));
    }

    nbt
}

// Sponge v2 entity layout: vanilla MC fields flat at top level, with the
// entity-type resource location under `Id` (capitalised).
fn convert_entities_v2(region: &Region) -> NbtList {
    let mut entities = NbtList::new();
    for entity in &region.entities {
        let mut nbt = vanilla_entity_nbt(entity, region.position);
        nbt.insert("Id", NbtTag::String(sponge_entity_id(entity)));
        entities.push(NbtTag::Compound(nbt));
    }
    entities
}

// Sponge v3 entity layout: top-level { Id, Pos, Data }, where Data is the
// vanilla MC chunk-format entity NBT.
fn convert_entities_v3(region: &Region) -> NbtList {
    let mut entities = NbtList::new();
    for entity in &region.entities {
        let rel = (
            entity.position.0 - region.position.0 as f64,
            entity.position.1 - region.position.1 as f64,
            entity.position.2 - region.position.2 as f64,
        );
        let data = vanilla_entity_nbt(entity, region.position);

        let pos_list = NbtList::from(vec![
            NbtTag::Double(rel.0),
            NbtTag::Double(rel.1),
            NbtTag::Double(rel.2),
        ]);

        let mut wrapper = NbtCompound::new();
        wrapper.insert("Id", NbtTag::String(sponge_entity_id(entity)));
        wrapper.insert("Pos", NbtTag::List(pos_list));
        wrapper.insert("Data", NbtTag::Compound(data));
        entities.push(NbtTag::Compound(wrapper));
    }
    entities
}

fn parse_block_palette(region_tag: &NbtCompound, max_entries: usize) -> Result<Vec<BlockState>> {
    let palette_compound = region_tag.get::<_, &NbtCompound>("Palette")?;
    let palette_max = region_tag
        .get::<_, i32>("PaletteMax") // V2
        .unwrap_or(palette_compound.len() as i32); // V3
    let palette_max = usize::try_from(palette_max)
        .ok()
        .filter(|&max| max <= max_entries)
        .ok_or_else(|| format!("PaletteMax {palette_max} is not between 0 and {max_entries}"))?;
    let mut palette = vec![BlockState::new("minecraft:air".to_string()); palette_max + 1];

    for (block_state_str, value) in palette_compound.inner() {
        if let NbtTag::Int(id) = value {
            let slot = usize::try_from(*id)
                .ok()
                .and_then(|id| palette.get_mut(id))
                .ok_or_else(|| format!("Palette id {id} is outside PaletteMax {palette_max}"))?;
            *slot = parse_block_state(block_state_str);
        }
    }

    Ok(palette)
}

fn parse_block_state(input: &str) -> BlockState {
    if let Some((name, properties_str)) = input.split_once('[') {
        let name: SmolStr = name.into();
        let properties = properties_str
            .trim_end_matches(']')
            .split(',')
            .filter_map(|prop| {
                let mut parts = prop.splitn(2, '=');
                Some((
                    SmolStr::from(parts.next()?.trim()),
                    SmolStr::from(parts.next()?.trim()),
                ))
            })
            .collect();
        BlockState { name, properties }
    } else {
        BlockState::new(input.to_string())
    }
}

pub fn encode_varint(value: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    encode_varint_into(value, &mut bytes);
    bytes
}

#[inline]
fn encode_varint_into(value: u32, buf: &mut Vec<u8>) {
    let mut val = value;
    loop {
        let mut byte = (val & 0b0111_1111) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0b1000_0000;
        }
        buf.push(byte);
        if val == 0 {
            break;
        }
    }
}

#[cfg(test)]
fn decode_varint<R: Read>(reader: &mut R) -> Result<u32> {
    let mut result = 0u32;
    let mut shift = 0;
    loop {
        let mut byte = [0u8; 1];
        reader.read_exact(&mut byte)?;
        result |= ((byte[0] & 0b0111_1111) as u32) << shift;
        if byte[0] & 0b1000_0000 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 32 {
            return Err("Varint is too long".into());
        }
    }
}

#[inline]
fn varint_len(mut v: u32) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

/// Stream a Sponge v2/v3 `BlockData`/`Data` ByteArray tag payload (4-byte big-endian
/// length + varint bytes) directly from `region`'s storage rows without materializing
/// a dense `Vec<u32>` or `Vec<u8>`.
fn stream_sponge_block_data<W: std::io::Write>(
    w: &mut W,
    region: &Region,
    mapping: Option<&[i32]>,
    max_mapped_id: i32,
) -> std::io::Result<()> {
    let bbox = region.get_bounding_box();
    let (width, height, length) = bbox.get_dimensions();
    let volume = (width as usize) * (height as usize) * (length as usize);

    let single_byte = max_mapped_id < 128;
    let total_bytes: usize = if single_byte {
        volume
    } else {
        let (counts, _) = region.palette_counts();
        counts
            .iter()
            .enumerate()
            .map(|(orig_id, &count)| {
                let mapped = match mapping {
                    Some(m) => m.get(orig_id).copied().unwrap_or(0) as u32,
                    None => orig_id as u32,
                };
                count * varint_len(mapped)
            })
            .sum()
    };

    let len_i32 = i32::try_from(total_bytes).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Sponge BlockData exceeds i32::MAX bytes",
        )
    })?;
    w.write_all(&len_i32.to_be_bytes())?;

    let mut row_buf: Vec<u8> = Vec::with_capacity(width as usize);
    let storage = region.storage();
    let (min_x, max_x) = (bbox.min.0, bbox.max.0);

    if single_byte {
        let identity = mapping.is_none_or(|m| m.iter().enumerate().all(|(i, &v)| v == i as i32));
        if identity {
            for y in bbox.min.1..=bbox.max.1 {
                for z in bbox.min.2..=bbox.max.2 {
                    row_buf.clear();
                    for (_, seg) in storage.row(y, z, min_x, max_x) {
                        row_buf.extend(seg.iter().map(|&id| id as u8));
                    }
                    w.write_all(&row_buf)?;
                }
            }
        } else {
            let map_u8: Vec<u8> = mapping.unwrap().iter().map(|&v| v as u8).collect();
            for y in bbox.min.1..=bbox.max.1 {
                for z in bbox.min.2..=bbox.max.2 {
                    row_buf.clear();
                    for (_, seg) in storage.row(y, z, min_x, max_x) {
                        row_buf.extend(
                            seg.iter()
                                .map(|&id| map_u8.get(id as usize).copied().unwrap_or(0)),
                        );
                    }
                    w.write_all(&row_buf)?;
                }
            }
        }
    } else {
        for y in bbox.min.1..=bbox.max.1 {
            for z in bbox.min.2..=bbox.max.2 {
                row_buf.clear();
                for (_, seg) in storage.row(y, z, min_x, max_x) {
                    for &orig_id in seg.iter() {
                        let mapped = match mapping {
                            Some(m) => m.get(orig_id as usize).copied().unwrap_or(0) as u32,
                            None => orig_id,
                        };
                        encode_varint_into(mapped, &mut row_buf);
                    }
                }
                w.write_all(&row_buf)?;
            }
        }
    }
    Ok(())
}

/// Remove `BlockData` (v2) or `Blocks.Data` (v3) from a raw Sponge tree by value.
fn take_raw_block_data(root: &mut NbtMap) -> Option<Vec<i8>> {
    let schem = if matches!(root.get("Schematic"), Some(NbtValue::Compound(_))) {
        match root.get_mut("Schematic") {
            Some(NbtValue::Compound(schem)) => schem,
            _ => return None,
        }
    } else {
        root
    };
    let version = schem.get("Version").and_then(NbtValue::as_i32);
    let container = if version == Some(2) {
        schem
    } else {
        match schem.get_mut("Blocks") {
            Some(NbtValue::Compound(blocks)) => blocks,
            _ => return None,
        }
    };
    let key = if container.get("BlockData").is_some() {
        "BlockData"
    } else if container.get("Data").is_some() {
        "Data"
    } else {
        return None;
    };
    match container.remove(key) {
        Some(NbtValue::ByteArray(bytes)) => Some(bytes),
        Some(other) => {
            container.insert(key.to_string(), other);
            None
        }
        None => None,
    }
}

/// Remove the `BlockEntities` list from a raw Sponge tree: under `Blocks` in
/// v3, at the schematic level in v2.
fn take_raw_block_entities(root: &mut NbtMap) -> Vec<NbtValue> {
    let schem = if matches!(root.get("Schematic"), Some(NbtValue::Compound(_))) {
        match root.get_mut("Schematic") {
            Some(NbtValue::Compound(schem)) => schem,
            _ => return Vec::new(),
        }
    } else {
        root
    };
    let version = schem.get("Version").and_then(NbtValue::as_i32);
    let container = if version == Some(2) {
        schem
    } else {
        match schem.get_mut("Blocks") {
            Some(NbtValue::Compound(blocks)) => blocks,
            _ => return Vec::new(),
        }
    };
    match container.remove("BlockEntities") {
        Some(NbtValue::List(list)) => list,
        Some(other) => {
            container.insert("BlockEntities".to_string(), other);
            Vec::new()
        }
        None => Vec::new(),
    }
}

fn block_entities_from_raw(list: Vec<NbtValue>, version: i32) -> Result<Vec<BlockEntity>> {
    list.into_iter()
        .enumerate()
        .map(|(index, tag)| {
            let NbtValue::Compound(mut map) = tag else {
                return Err(format!("Sponge block entity {index} must be a compound").into());
            };
            // The v3 wrapper owns the local address and id. The payload
            // can contain a stale world-space Pos after a world import.
            if version == 3 {
                if let Some(data) = map.remove("Data") {
                    let NbtValue::Compound(data) = data else {
                        return Err(
                            format!("Sponge block entity {index} Data must be a compound").into(),
                        );
                    };
                    for (key, value) in data {
                        if map.get(&key).is_none() {
                            map.insert(key, value);
                        }
                    }
                }
            }
            Ok(BlockEntity::from_nbt_map(map))
        })
        .collect()
}

// WorldEdit v2 writes the absolute minimum in Offset, with the paste
// displacement in Metadata. In v3 Offset is the displacement and only
// Metadata.WorldEdit.Origin supplies an absolute anchor. A bare paste
// offset gives us no reliable world coordinates.
fn worldedit_v2(metadata: &NbtCompound) -> bool {
    ["WEOffsetX", "WEOffsetY", "WEOffsetZ"]
        .iter()
        .all(|key| metadata.get::<_, i32>(*key).is_ok())
        || metadata
            .get::<_, &NbtCompound>("WorldEdit")
            .is_ok_and(|we| we.get::<_, &[i32]>("Offset").is_ok_and(|v| v.len() == 3))
}

fn worldedit_origin(schem: &NbtCompound, metadata: &NbtCompound, version: i32) -> Option<[i32; 3]> {
    let offset = schem.get::<_, &[i32]>("Offset").ok();
    if version == 2 && worldedit_v2(metadata) {
        return offset?.try_into().ok();
    }
    if version != 3 {
        return None;
    }
    let worldedit = metadata.get::<_, &NbtCompound>("WorldEdit").ok()?;
    let origin: [i32; 3] = worldedit.get::<_, &[i32]>("Origin").ok()?.try_into().ok()?;
    let [x, y, z]: [i32; 3] = offset.unwrap_or(&[0; 3]).try_into().ok()?;
    Some([
        origin[0].checked_add(x)?,
        origin[1].checked_add(y)?,
        origin[2].checked_add(z)?,
    ])
}

/// Entity positions are relative to the schematic per the Sponge spec, but some
/// writers (WorldEdit's v2 output) store them in world coordinates. For
/// unlabelled v2 files require every entity to lie outside the schematic's
/// box and inside the box at `Offset` before correcting for this convention.
fn shift_world_space_entities(schem: &NbtCompound, size: (u32, u32, u32), entities: &mut [Entity]) {
    let Ok(offset) = schem.get::<_, &[i32]>("Offset") else {
        return;
    };
    let [ox, oy, oz] = match offset {
        [x, y, z] => [*x as f64, *y as f64, *z as f64],
        _ => return,
    };
    let (w, h, l) = (size.0 as f64, size.1 as f64, size.2 as f64);
    let inside = |(x, y, z): (f64, f64, f64)| {
        (0.0..=w).contains(&x) && (0.0..=h).contains(&y) && (0.0..=l).contains(&z)
    };
    let worldedit = schem
        .get::<_, &NbtCompound>("Metadata")
        .is_ok_and(worldedit_v2);
    let world_space = worldedit
        || entities.iter().all(|e| {
            let (x, y, z) = e.position;
            !inside((x, y, z)) && inside((x - ox, y - oy, z - oz))
        });
    if world_space {
        for entity in entities {
            entity.translate([-ox, -oy, -oz]);
        }
    }
}

fn parse_entities(region_tag: &NbtCompound, version: i32) -> Result<Vec<Entity>> {
    if !region_tag.contains_key("Entities") {
        return Ok(Vec::new());
    }
    let entities_list = region_tag.get::<_, &NbtList>("Entities")?;
    let mut entities = Vec::new();

    for (index, tag) in entities_list.iter().enumerate() {
        let NbtTag::Compound(compound) = tag else {
            return Err(format!("Sponge entity {index} must be a compound").into());
        };
        entities.push(if version >= 3 {
            parse_entity_compound(compound)?
        } else {
            Entity::from_nbt(compound)?
        });
    }

    Ok(entities)
}

// Sponge v3 wraps the vanilla MC entity NBT in a `Data` sub-compound with
// `Id`/`Pos` hoisted to the top. v2 and legacy Nucleation output put the
// vanilla NBT directly at the top level. This accepts both shapes.
fn parse_entity_compound(compound: &NbtCompound) -> std::result::Result<Entity, String> {
    if let Ok(data) = compound.get::<_, &NbtCompound>("Data") {
        let mut merged = data.clone();

        // Top-level Id/Pos are authoritative per spec.
        if let Ok(top_id) = compound.get::<_, &str>("Id") {
            merged.insert("id", NbtTag::String(top_id.to_string()));
        }
        if let Ok(top_pos) = compound.get::<_, &NbtList>("Pos") {
            merged.insert("Pos", NbtTag::List(top_pos.clone()));
        }

        Entity::from_nbt(&merged)
    } else {
        Entity::from_nbt(compound)
    }
}

use crate::formats::manager::{SchematicExporter, SchematicImporter};

pub struct SchematicFormat;

impl SchematicImporter for SchematicFormat {
    fn name(&self) -> String {
        "schematic".to_string()
    }

    fn detect(&self, data: &[u8]) -> bool {
        is_schematic(data)
    }

    fn detect_bounded(&self, data: &[u8], limits: &crate::formats::limits::DecodeLimits) -> bool {
        is_schematic_bounded(data, limits)
    }

    fn read(&self, data: &[u8]) -> Result<UniversalSchematic> {
        from_schematic(data)
    }

    fn read_bounded(
        &self,
        data: &[u8],
        limits: &crate::formats::limits::DecodeLimits,
    ) -> Result<UniversalSchematic> {
        from_schematic_bounded(data, limits)
    }
}

impl SchematicExporter for SchematicFormat {
    fn name(&self) -> String {
        "schematic".to_string()
    }

    fn extensions(&self) -> Vec<String> {
        vec!["schem".to_string(), "schematic".to_string()]
    }

    fn available_versions(&self) -> Vec<String> {
        SchematicVersion::get_all()
            .iter()
            .map(|v| v.as_str().to_string())
            .collect()
    }

    fn default_version(&self) -> String {
        SchematicVersion::get_default().as_str().to_string()
    }

    fn write(&self, schematic: &UniversalSchematic, version: Option<&str>) -> Result<Vec<u8>> {
        if let Some(v) = version {
            match SchematicVersion::from_str(v) {
                Some(ver) => to_schematic_version(schematic, ver),
                None => Err(format!("Unsupported version: {}", v).into()),
            }
        } else {
            to_schematic(schematic)
        }
    }
}

#[cfg(test)]
mod tests {

    /// WorldEdit's v2 writer stores entity positions in world coordinates;
    /// they must come back relative to the schematic, like its blocks.
    #[test]
    fn world_space_v2_entities_are_made_relative() {
        let data = std::fs::read("tests/samples/Evaluator.schem").unwrap();
        let schematic = from_schematic(&data).unwrap();
        let region = &schematic.default_region;
        assert_eq!(region.entities.len(), 8);
        let (w, h, l) = region.get_dimensions();
        for entity in &region.entities {
            let (x, y, z) = entity.position;
            assert!(
                (0.0..=w as f64).contains(&x)
                    && (0.0..=h as f64).contains(&y)
                    && (0.0..=l as f64).contains(&z),
                "entity at {:?} outside {:?}",
                entity.position,
                (w, h, l)
            );
        }
        // Compaction no longer stretches to reach far-away entities.
        assert_eq!(region.to_compact().size, region.get_tight_dimensions());
    }

    use std::fs;
    use std::fs::File;
    use std::io::{Cursor, Write};
    use std::path::Path;

    use crate::litematic::{from_litematic, to_litematic};
    use crate::{BlockState, UniversalSchematic};

    use super::*;

    #[test]
    fn already_compact_single_region_round_trips_in_both_versions() {
        let mut original = UniversalSchematic::new("compact-export".into());
        original.fill_cuboid_str((0, 0, 0), (7, 5, 3), "minecraft:stone");
        assert!(original.default_region.is_content_compact());

        for version in [SchematicVersion::V2, SchematicVersion::V3] {
            let bytes = to_schematic_version(&original, version).unwrap();
            let decoded = from_schematic(&bytes).unwrap();
            assert_eq!(decoded.get_dimensions(), (8, 6, 4));
            assert_eq!(decoded.default_region.count_non_air_blocks(), 8 * 6 * 4);
            assert_eq!(decoded.get_block(7, 5, 3).unwrap().name, "minecraft:stone");
        }
    }

    /// A `.schem` that carries its own test keeps it across resaves, exactly
    /// as a `.litematic` does — one embedding, every carrier. Root-level and
    /// not inside `Metadata`, for the same reasons as the litematic writer.
    #[test]
    fn schematic_preserves_an_embedded_test_across_a_resave() {
        let spec = r#"{"name":"a door opens","checks":[{"tick":0,"expect":"quiescent"}]}"#;

        for version in [SchematicVersion::V2, SchematicVersion::V3] {
            let mut schem = UniversalSchematic::new("carrier".into());
            schem.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));
            schem.metadata.embedded_test = Some(spec.to_string());

            let first = to_schematic_version(&schem, version).expect("writes");
            let reloaded = from_schematic(&first).expect("reads");
            assert_eq!(
                reloaded.metadata.embedded_test.as_deref(),
                Some(spec),
                "{version:?}: the embedded test must survive one round trip"
            );

            let second = to_schematic_version(&reloaded, version).expect("writes again");
            let twice = from_schematic(&second).expect("reads again");
            assert_eq!(
                twice.metadata.embedded_test.as_deref(),
                Some(spec),
                "{version:?}: re-saving a loaded build must not drop its test"
            );

            // A build with no test writes no tag at all, rather than an empty one.
            let plain = to_schematic_version(&UniversalSchematic::new("plain".into()), version)
                .expect("writes");
            let back = from_schematic(&plain).expect("reads");
            assert_eq!(back.metadata.embedded_test, None, "{version:?}");
        }
    }

    /// A Sponge v2 file with one block, claiming `palette_max` palette entries.
    fn schem_with_palette_max(palette_max: i32) -> Vec<u8> {
        let mut build = UniversalSchematic::new("palette".into());
        build.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));
        let bytes = to_schematic_version(&build, SchematicVersion::V2).unwrap();
        let (mut root, name) =
            read_nbt(&mut GzDecoder::new(&bytes[..]), Flavor::Uncompressed).unwrap();
        let schem = match root.get_mut::<_, &mut NbtCompound>("Schematic") {
            Ok(schem) => schem,
            Err(_) => &mut root,
        };
        assert!(schem.get::<_, i32>("PaletteMax").is_ok());
        schem.insert("PaletteMax", palette_max);
        let mut out = Vec::new();
        quartz_nbt::io::write_nbt(
            &mut out,
            Some(&name),
            &root,
            Flavor::GzCompressedWith(Compression::fast()),
        )
        .unwrap();
        out
    }

    #[test]
    fn negative_palette_max_is_refused() {
        for palette_max in [-1, -2, i32::MIN] {
            let error = from_schematic(&schem_with_palette_max(palette_max)).unwrap_err();
            assert!(error.to_string().contains("PaletteMax"), "{error}");
        }
    }

    #[test]
    fn huge_palette_max_is_refused_before_allocating() {
        let mut limits = crate::formats::limits::DecodeLimits::default();
        let max = i32::try_from(limits.max_palette_entries).unwrap();
        for palette_max in [max + 1, i32::MAX] {
            let error = from_schematic(&schem_with_palette_max(palette_max)).unwrap_err();
            assert!(error.to_string().contains("PaletteMax"), "{error}");
        }
        // The caller's own limit counts, and a claim within it still reads.
        limits.max_palette_entries = 16;
        assert!(from_schematic_bounded(&schem_with_palette_max(17), &limits).is_err());
        let build = from_schematic_bounded(&schem_with_palette_max(8), &limits).unwrap();
        assert_eq!(build.get_block(0, 0, 0).unwrap().name, "minecraft:stone");
    }

    /// Author and Description must survive our own `.schem` round trip.
    ///
    /// The writer always emitted `Metadata.{Name, Author, Description}`; the
    /// reader used to take only `Name` back, so `.litematic -> .schem`
    /// conversion silently dropped attribution (issue #7).
    #[test]
    fn schem_round_trip_keeps_author_and_description() {
        let mut schematic = UniversalSchematic::new("demo".to_string());
        schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));
        schematic.metadata.author = Some("Notch".to_string());
        schematic.metadata.description = Some("desc-marker".to_string());
        schematic.metadata.created = Some(1_700_000_000_000);

        let bytes = to_schematic(&schematic).expect("write .schem");
        let back = from_schematic(&bytes).expect("read .schem");

        assert_eq!(back.metadata.name.as_deref(), Some("demo"));
        assert_eq!(back.metadata.author.as_deref(), Some("Notch"));
        assert_eq!(back.metadata.description.as_deref(), Some("desc-marker"));
        assert_eq!(back.metadata.created, Some(1_700_000_000_000));
    }

    /// A `.schem` with no attribution still reads, with the fields absent
    /// rather than invented.
    #[test]
    fn schem_without_attribution_reads_with_absent_fields() {
        let mut schematic = UniversalSchematic::new("plain".to_string());
        schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));

        let bytes = to_schematic(&schematic).expect("write .schem");
        let back = from_schematic(&bytes).expect("read .schem");

        assert_eq!(back.metadata.name.as_deref(), Some("plain"));
        assert_eq!(back.metadata.author, None);
        assert_eq!(back.metadata.description, None);
    }

    /// Sponge v3 marks `BlockEntities` optional, and FAWE omits the key
    /// outright when a build has none. Our own writer always emits the list,
    /// so strip it back out to get the file those exports actually produce:
    /// the importer must read the blocks rather than error on the absent key.
    #[test]
    fn schem_v3_reads_a_region_that_omits_block_entities() {
        let mut schematic = UniversalSchematic::new("no block entities".to_string());
        schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone".to_string()));

        let bytes = to_schematic(&schematic).expect("write .schem");
        let (mut root, root_name) = {
            let mut gz = GzDecoder::new(BufReader::new(&bytes[..]));
            read_nbt(&mut gz, Flavor::Uncompressed).expect("decode .schem")
        };

        {
            let schem = root
                .get_mut::<_, &mut NbtCompound>("Schematic")
                .expect("Schematic compound");
            let blocks = schem
                .get::<_, &NbtCompound>("Blocks")
                .expect("Blocks compound");
            assert!(
                blocks.contains_key("BlockEntities"),
                "writer stopped emitting BlockEntities — this test no longer strips anything"
            );

            let mut stripped = NbtCompound::new();
            for (key, value) in blocks.inner().iter() {
                if key != "BlockEntities" {
                    stripped.insert(key.clone(), value.clone());
                }
            }
            schem.insert("Blocks", stripped);
        }

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        quartz_nbt::io::write_nbt(&mut encoder, Some(&root_name), &root, Flavor::Uncompressed)
            .expect("re-encode .schem");
        let without_block_entities = encoder.finish().expect("finish gzip");

        let back =
            from_schematic(&without_block_entities).expect("read .schem lacking BlockEntities");

        assert!(back.get_block_entities_as_list().is_empty());
        assert_eq!(
            back.get_block(0, 0, 0).map(|b| b.name.as_str()),
            Some("minecraft:stone")
        );
    }

    #[test]
    fn test_schematic_file_generation() {
        // Create a test schematic
        let mut schematic = UniversalSchematic::new("Test Schematic".to_string());
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        for x in 0..5 {
            for y in 0..5 {
                for z in 0..5 {
                    if (x + y + z) % 2 == 0 {
                        schematic.set_block(x, y, z, &stone);
                    } else {
                        schematic.set_block(x, y, z, &dirt);
                    }
                }
            }
        }

        // Convert the schematic to .schem format
        let schem_data = to_schematic(&schematic).expect("Failed to convert schematic");

        // Save the .schem file
        let mut file = File::create("test_schematic.schem").expect("Failed to create file");
        file.write_all(&schem_data)
            .expect("Failed to write to file");

        // Read the .schem file back
        let loaded_schem_data = std::fs::read("test_schematic.schem").expect("Failed to read file");

        // Parse the loaded .schem data
        let loaded_schematic =
            from_schematic(&loaded_schem_data).expect("Failed to parse schematic");

        // Compare the original and loaded schematics
        assert_eq!(schematic.metadata.name, loaded_schematic.metadata.name);
        assert_eq!(
            schematic.other_regions.len(),
            loaded_schematic.other_regions.len()
        );
        // Compare tight dimensions (actual content) instead of allocated bounds
        // The export uses compact regions, so loaded schematic will have tight bounds
        assert_eq!(
            schematic.get_tight_dimensions(),
            loaded_schematic.get_dimensions() // Loaded will have tight bounds as its actual size
        );

        let original_region = schematic.default_region;
        let loaded_region = loaded_schematic.default_region;

        assert_eq!(original_region.entities.len(), loaded_region.entities.len());
        assert_eq!(
            original_region.block_entities.len(),
            loaded_region.block_entities.len()
        );

        // Clean up the generated file
        //std::fs::remove_file("test_schematic.schem").expect("Failed to remove file");
    }

    #[test]
    fn test_varint_encoding_decoding() {
        let test_cases = vec![
            0u32,
            1u32,
            127u32,
            128u32,
            255u32,
            256u32,
            65535u32,
            65536u32,
            4294967295u32,
        ];

        for &value in &test_cases {
            let encoded = encode_varint(value);

            let mut cursor = Cursor::new(encoded);
            let decoded = decode_varint(&mut cursor).unwrap();

            assert_eq!(
                value, decoded,
                "Encoding and decoding failed for value: {}",
                value
            );
        }
    }

    #[cfg(test)]
    fn parse_block_data(
        region_tag: &NbtCompound,
        width: u32,
        height: u32,
        length: u32,
    ) -> Result<Vec<u32>> {
        let raw = region_tag
            .get::<_, &Vec<i8>>("BlockData")
            .or(region_tag.get::<_, &Vec<i8>>("Data"))?;
        let bounds = crate::bounding_box::BoundingBox::from_position_and_size(
            (0, 0, 0),
            (width as i32, height as i32, length as i32),
        );
        let storage = crate::region_storage::Storage::from_sponge_varints(
            bounds.clone(),
            raw,
            usize::MAX,
            0,
        )
        .map_err(crate::formats::error::FormatError::Parse)?;
        Ok(storage.dense(&bounds).into_owned())
    }

    #[test]
    fn test_parse_block_data() {
        let mut nbt = NbtCompound::new();
        let block_data = [0, 1, 2, 1, 0, 2, 1, 0]; // 8 blocks
        let encoded_block_data: Vec<u8> =
            block_data.iter().flat_map(|&v| encode_varint(v)).collect();

        nbt.insert(
            "BlockData",
            NbtTag::ByteArray(encoded_block_data.iter().map(|&x| x as i8).collect()),
        );

        let parsed_data = parse_block_data(&nbt, 2, 2, 2).expect("Failed to parse block data");
        assert_eq!(parsed_data, vec![0, 1, 2, 1, 0, 2, 1, 0]);
    }

    #[test]
    fn large_schem_roundtrip_keeps_uniform_interior_chunks_collapsed() {
        // 112x112x112 = 1.40M cells (> STREAM_CHUNKED_THRESHOLD)
        let mut schem = UniversalSchematic::new("SolidBox".to_string());
        schem.fill_cuboid_str((0, 0, 0), (111, 111, 111), "minecraft:stone");
        let bytes = to_schematic(&schem).unwrap();
        assert!(is_schematic(&bytes));
        assert!(!crate::formats::litematic::is_litematic(&bytes));
        let decoded = from_schematic(&bytes).unwrap();
        assert_eq!(decoded.default_region.count_non_air_blocks(), 112 * 112 * 112);
        let storage = decoded.default_region.storage();
        assert!(storage.chunked_grid_info().is_some());
        // Interior chunk (3, 3, 3) must remain Uniform, not allocate a 16 KiB cell box.
        assert!(matches!(
            storage.chunk_ref(3, 3, 3),
            Some(crate::region_storage::ChunkRef::Uniform(_))
        ));
        let (counts, tight) = decoded.default_region.palette_counts();
        let stone_idx = decoded
            .default_region
            .palette_slice()
            .iter()
            .position(|b| b.name == "minecraft:stone")
            .unwrap();
        assert_eq!(counts[stone_idx], 112 * 112 * 112);
        assert_eq!(
            tight,
            Some(crate::bounding_box::BoundingBox::new((0, 0, 0), (111, 111, 111)))
        );
    }

    #[test]
    fn huge_schem_streams_block_data_without_buffering_byte_array() {
        // 224x224x224 = 11.24M bytes (> 8 MiB MAX_INLINE_BLOCK_DATA -> triggers streaming reader!)
        let mut schem = UniversalSchematic::new("HugeSolid".to_string());
        schem.fill_cuboid_str((0, 0, 0), (223, 223, 223), "minecraft:stone");
        let bytes = to_schematic(&schem).unwrap();
        let decoded = from_schematic(&bytes).unwrap();
        assert_eq!(decoded.default_region.count_non_air_blocks(), 224 * 224 * 224);
        assert!(matches!(
            decoded.default_region.storage().chunk_ref(5, 5, 5),
            Some(crate::region_storage::ChunkRef::Uniform(_))
        ));
    }

    #[test]
    fn block_data_checks_multibyte_indices_and_declared_volume() {
        let mut nbt = NbtCompound::new();
        for (bytes, expected) in [
            (vec![0, 127, 0x80, 1, 0xac, 2], Some(vec![0, 127, 128, 300])),
            (vec![0, 1, 2], None),
            (vec![0, 1, 2, 3, 4], None),
            (vec![0, 1, 2, 0x80], None),
            (vec![0, 1, 2, 0xff, 0xff, 0xff, 0xff, 0x10], None),
        ] {
            nbt.insert(
                "Data",
                NbtTag::ByteArray(bytes.into_iter().map(|v| v as i8).collect()),
            );
            assert_eq!(parse_block_data(&nbt, 2, 1, 2).ok(), expected);
        }
    }

    #[test]
    fn test_convert_palette_v3() {
        let palette = vec![
            BlockState::new("minecraft:stone".to_string()),
            BlockState::new("minecraft:dirt".to_string()),
            BlockState {
                name: "minecraft:wool".into(),
                properties: vec![("color".into(), "red".into())],
            },
        ];

        let (nbt_palette, max_id) = convert_palette(&palette);

        // V3 now ensures air is always at index 0 for WorldEdit compatibility
        assert_eq!(max_id, 3); // air=0, stone=1, dirt=2, wool=3
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:air").unwrap(), 0);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:stone").unwrap(), 1);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:dirt").unwrap(), 2);
        assert_eq!(
            nbt_palette
                .get::<_, i32>("minecraft:wool[color=red]")
                .unwrap(),
            3
        );
    }

    #[test]
    fn test_convert_palette_v2() {
        let palette = vec![
            BlockState::new("minecraft:stone".to_string()),
            BlockState::new("minecraft:dirt".to_string()),
            BlockState {
                name: "minecraft:wool".into(),
                properties: vec![("color".into(), "red".into())],
            },
        ];

        let (nbt_palette, max_id) = convert_palette_v2(&palette);

        // V2 behavior: Air is always at index 0, other blocks follow
        assert_eq!(max_id, 3); // Air=0, stone=1, dirt=2, wool=3
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:air").unwrap(), 0);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:stone").unwrap(), 1);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:dirt").unwrap(), 2);
        assert_eq!(
            nbt_palette
                .get::<_, i32>("minecraft:wool[color=red]")
                .unwrap(),
            3
        );
    }

    #[test]
    fn test_convert_palette_v3_with_air() {
        let palette = vec![
            BlockState::new("minecraft:air".to_string()),
            BlockState::new("minecraft:stone".to_string()),
            BlockState::new("minecraft:dirt".to_string()),
        ];

        let (nbt_palette, max_id) = convert_palette(&palette);

        // V3 with air explicitly in palette - air should still be at index 0
        assert_eq!(max_id, 2);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:air").unwrap(), 0);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:stone").unwrap(), 1);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:dirt").unwrap(), 2);
    }

    #[test]
    fn test_convert_palette_with_mapping() {
        let palette = vec![
            BlockState::new("minecraft:stone".to_string()),
            BlockState::new("minecraft:unknown".to_string()), // Should be mapped to air
            BlockState::new("minecraft:dirt".to_string()),
        ];

        let (nbt_palette, mapping, max_id) = convert_palette_with_mapping(&palette);
        assert_eq!(max_id, 2);

        // Check palette structure
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:air").unwrap(), 0);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:stone").unwrap(), 1);
        assert_eq!(nbt_palette.get::<_, i32>("minecraft:dirt").unwrap(), 2);

        // Check mapping array
        assert_eq!(mapping[0], 1); // stone -> 1
        assert_eq!(mapping[1], 0); // unknown -> 0 (air)
        assert_eq!(mapping[2], 2); // dirt -> 2
    }
    #[test]
    fn test_import_new_chest_test_schem() {
        let name = "new_chest_test";
        let input_path_str = format!("tests/samples/{}.schem", name);
        let schem_path = Path::new(&input_path_str);
        assert!(schem_path.exists(), "Sample .schem file not found");
        let schem_data =
            fs::read(schem_path).unwrap_or_else(|_| panic!("Failed to read {}", input_path_str));

        let schematic = from_schematic(&schem_data).expect("Failed to parse schematic");
        assert_eq!(schematic.metadata.name, Some("Unnamed".to_string()));
    }

    #[test]
    fn test_conversion() {
        let output_dir_path = Path::new("tests/output");
        if !output_dir_path.exists() {
            fs::create_dir_all(output_dir_path)
                .expect("Failed to create output directory 'tests/output'");
        }
        let schem_name = "tests/samples/cutecounter.schem";
        let output_litematic_name = "tests/output/cutecounter.litematic";
        let output_schematic_name = "tests/output/cutecounter.schem";

        //load the schem as a UniversalSchematic
        let schem_data = fs::read(schem_name).expect("Failed to read schem file");
        let schematic = from_schematic(&schem_data).expect("Failed to parse schematic");

        //convert the UniversalSchematic to a Litematic
        let litematic_output_data =
            to_litematic(&schematic).expect("Failed to convert to litematic");
        let mut litematic_output_file =
            File::create(output_litematic_name).expect("Failed to create litematic file");
        litematic_output_file
            .write_all(&litematic_output_data)
            .expect("Failed to write litematic file");

        //load back from the litematic file
        let litematic_data =
            fs::read(output_litematic_name).expect("Failed to read litematic file");
        let schematic_from_litematic =
            from_litematic(&litematic_data).expect("Failed to parse litematic");

        //convert the Litematic back to a UniversalSchematic
        let schematic_output_data =
            to_schematic(&schematic_from_litematic).expect("Failed to convert to schematic");
        let mut schematic_output_file =
            File::create(output_schematic_name).expect("Failed to create schematic file");
        schematic_output_file
            .write_all(&schematic_output_data)
            .expect("Failed to write schematic file");
    }

    /// Test that sponge schematic export stores block entity and entity positions
    /// relative to the schematic origin [0,0,0] (without offset applied).
    #[test]
    fn test_schematic_relative_positions_in_nbt() {
        use crate::block_entity::BlockEntity;
        use crate::entity::Entity;

        let mut schematic = UniversalSchematic::new("RelativePositionTest".to_string());

        let stone = BlockState::new("minecraft:stone".to_string());
        // Place blocks at offset positions so compact region has non-zero position
        schematic.set_block(10, 20, 30, &stone);
        schematic.set_block(11, 21, 31, &stone);

        // Add a block entity at absolute position (10, 20, 30)
        let block_entity = BlockEntity::new("minecraft:chest".to_string(), (10, 20, 30));
        schematic.default_region.add_block_entity(block_entity);

        // Add an entity at absolute position (10.5, 20.0, 30.5)
        let entity = Entity::new("minecraft:creeper".to_string(), (10.5, 20.0, 30.5));
        schematic.default_region.add_entity(entity);

        // Export to schematic v3
        let schem_data = to_schematic_v3(&schematic, DEFAULT_COMPRESSION).unwrap();

        // Parse back the raw NBT
        let reader = std::io::BufReader::new(schem_data.as_slice());
        let mut gz = GzDecoder::new(reader);
        let (root, _) = read_nbt(&mut gz, Flavor::Uncompressed).unwrap();
        let schem = root.get::<_, &NbtCompound>("Schematic").unwrap();

        // Offset should be at (10, 20, 30) - the compact region position
        let offset = schem.get::<_, &[i32]>("Offset").unwrap();
        assert_eq!(offset, &[10, 20, 30]);

        // Block entity positions should be relative to origin (not offset)
        let blocks = schem.get::<_, &NbtCompound>("Blocks").unwrap();
        let block_entities = blocks.get::<_, &NbtList>("BlockEntities").unwrap();
        assert_eq!(block_entities.len(), 1);
        if let NbtTag::Compound(be_nbt) = &block_entities[0] {
            let pos = be_nbt.get::<_, &[i32]>("Pos").unwrap();
            // Absolute (10,20,30) minus offset (10,20,30) = relative (0,0,0)
            assert_eq!(
                pos,
                &[0, 0, 0],
                "Block entity position should be relative to schematic origin, got {:?}",
                pos
            );
        } else {
            panic!("Expected compound tag for block entity");
        }

        // Test entity positions via v2 (v3 has a pre-existing bug where entities
        // are filtered out due to case-sensitive "Id" vs "id" check)
        let schem_v2_data = to_schematic_v2(&schematic, DEFAULT_COMPRESSION).unwrap();
        let reader_v2 = std::io::BufReader::new(schem_v2_data.as_slice());
        let mut gz_v2 = GzDecoder::new(reader_v2);
        let (root_v2, _) = read_nbt(&mut gz_v2, Flavor::Uncompressed).unwrap();
        let schem_v2 = root_v2.get::<_, &NbtCompound>("Schematic").unwrap();

        let entities_v2 = schem_v2.get::<_, &NbtList>("Entities").unwrap();
        assert_eq!(entities_v2.len(), 1);
        if let NbtTag::Compound(ent_nbt) = &entities_v2[0] {
            let pos = ent_nbt.get::<_, &NbtList>("Pos").unwrap();
            let x = pos.get::<f64>(0).unwrap();
            let y = pos.get::<f64>(1).unwrap();
            let z = pos.get::<f64>(2).unwrap();
            // Absolute (10.5,20.0,30.5) minus offset (10,20,30) = relative (0.5,0.0,0.5)
            assert!(
                (x - 0.5).abs() < 0.001,
                "Entity X should be 0.5 relative, got {}",
                x
            );
            assert!(
                (y - 0.0).abs() < 0.001,
                "Entity Y should be 0.0 relative, got {}",
                y
            );
            assert!(
                (z - 0.5).abs() < 0.001,
                "Entity Z should be 0.5 relative, got {}",
                z
            );
        } else {
            panic!("Expected compound tag for entity");
        }
    }

    /// Test sponge schematic roundtrip preserves positions correctly after export/import.
    #[test]
    fn test_schematic_roundtrip_with_offset_positions() {
        use crate::block_entity::BlockEntity;
        use crate::entity::Entity;

        let mut schematic = UniversalSchematic::new("OffsetRoundtrip".to_string());

        let stone = BlockState::new("minecraft:stone".to_string());
        for x in 10..13 {
            for y in 20..23 {
                for z in 30..33 {
                    schematic.set_block(x, y, z, &stone);
                }
            }
        }

        let chest = BlockEntity::new("minecraft:chest".to_string(), (10, 20, 30));
        schematic.default_region.add_block_entity(chest);

        let creeper = Entity::new("minecraft:creeper".to_string(), (11.5, 21.0, 31.5));
        schematic.default_region.add_entity(creeper);

        // Roundtrip through v2 (v3 has a pre-existing entity export filter bug)
        let schem_data = to_schematic_v2(&schematic, DEFAULT_COMPRESSION).unwrap();
        let roundtrip = from_schematic(&schem_data).unwrap();

        let rt_region = &roundtrip.default_region;

        // Block entities - since import creates region at (0,0,0), positions stay relative
        // which is correct for sponge schematic (the offset is stored separately)
        assert_eq!(rt_region.block_entities.len(), 1);
        assert!(
            rt_region.block_entities.contains_key(&(0, 0, 0)),
            "Block entity should be at relative (0,0,0) after import, keys: {:?}",
            rt_region.block_entities.keys().collect::<Vec<_>>()
        );

        // Entities - positions should be relative to schematic origin
        // Entity at absolute (11.5, 21.0, 31.5) minus offset (10, 20, 30) = relative (1.5, 1.0, 1.5)
        assert_eq!(rt_region.entities.len(), 1);
        let rt_entity = &rt_region.entities[0];
        assert!(
            (rt_entity.position.0 - 1.5).abs() < 0.001,
            "Entity X should be 1.5 relative, got {}",
            rt_entity.position.0
        );
        assert!(
            (rt_entity.position.1 - 1.0).abs() < 0.001,
            "Entity Y should be 1.0 relative, got {}",
            rt_entity.position.1
        );
        assert!(
            (rt_entity.position.2 - 1.5).abs() < 0.001,
            "Entity Z should be 1.5 relative, got {}",
            rt_entity.position.2
        );
    }
}
