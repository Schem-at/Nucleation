use crate::block_entity::BlockEntity;
use crate::entity::Entity;
use crate::formats::error::{FormatError, Result};
use crate::formats::limits::{BoundedReader, DecodeLimits};
use crate::nbt::io::read_nbt_with_limits;
use crate::nbt::{Endian, NbtValue};
use crate::BlockState;
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use quartz_nbt::io::Flavor;
use quartz_nbt::{NbtCompound, NbtList, NbtTag};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};

// ─── Data Structures ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CompressionType {
    Gzip = 1,
    Zlib = 2,
    Uncompressed = 3,
    Lz4 = 4,
}

impl CompressionType {
    pub fn from_byte(b: u8) -> Result<Self> {
        match b {
            1 => Ok(CompressionType::Gzip),
            2 => Ok(CompressionType::Zlib),
            3 => Ok(CompressionType::Uncompressed),
            4 => Err("LZ4 compression (type 4) is not supported".into()),
            _ => Err(format!("Unknown compression type: {}", b).into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChunkSection {
    pub y: i8,
    pub palette: Vec<BlockState>,
    /// 4096 entries (16x16x16), each is an index into `palette`.
    pub block_states: Vec<u16>,
    /// Raw per-section biome NBT compound (1.18+ `biomes` tag: palette list of
    /// biome ids plus optional packed `data` array), preserved verbatim for
    /// lossless round-trips. `None` means "no biome data" — the writer falls
    /// back to a single-entry plains palette.
    pub biomes: Option<NbtCompound>,
}

#[derive(Debug, Clone)]
pub struct ChunkData {
    pub x: i32,
    pub z: i32,
    pub data_version: i32,
    pub status: String,
    pub sections: Vec<ChunkSection>,
    pub block_entities: Vec<BlockEntity>,
    pub entities: Vec<Entity>,
    /// Minimum section Y (e.g. -4 for overworld 1.18+)
    pub y_pos: i32,
}

#[derive(Debug, Clone)]
pub struct McaFile {
    pub chunks: Vec<Option<ChunkData>>,
    pub region_x: i32,
    pub region_z: i32,
}

// ─── Detection ──────────────────────────────────────────────────────────────

/// Check if data looks like an MCA region file.
///
/// A valid region is sector-aligned, has two 4 KiB header tables, and every
/// populated location entry points to a complete chunk record whose length and
/// compression byte fit inside its allocated sectors. Checking only the first
/// four bytes of a location entry produces false positives for large text files
/// such as textual structure SNBT.
pub fn is_mca(data: &[u8]) -> bool {
    const SECTOR_BYTES: usize = 4096;
    const HEADER_BYTES: usize = 2 * SECTOR_BYTES;

    if data.len() < HEADER_BYTES || !data.len().is_multiple_of(SECTOR_BYTES) {
        return false;
    }
    // Reject zip files (PK\x03\x04 magic) — these are handled by WorldZipFormat.
    if data.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
        return false;
    }

    let mut found_chunk = false;
    for i in 0..1024 {
        let offset = i * 4;
        let sector_offset = ((data[offset] as usize) << 16)
            | ((data[offset + 1] as usize) << 8)
            | data[offset + 2] as usize;
        let sector_count = data[offset + 3] as usize;

        if sector_offset == 0 && sector_count == 0 {
            continue;
        }
        if sector_offset < 2 || sector_count == 0 {
            return false;
        }

        let Some(byte_offset) = sector_offset.checked_mul(SECTOR_BYTES) else {
            return false;
        };
        let Some(allocated_bytes) = sector_count.checked_mul(SECTOR_BYTES) else {
            return false;
        };
        let Some(allocated_end) = byte_offset.checked_add(allocated_bytes) else {
            return false;
        };
        if byte_offset + 5 > data.len() || allocated_end > data.len() {
            return false;
        }

        let chunk_len = u32::from_be_bytes([
            data[byte_offset],
            data[byte_offset + 1],
            data[byte_offset + 2],
            data[byte_offset + 3],
        ]) as usize;
        let Some(record_len) = chunk_len.checked_add(4) else {
            return false;
        };
        let Some(chunk_end) = byte_offset.checked_add(record_len) else {
            return false;
        };
        if chunk_len <= 1 || record_len > allocated_bytes || chunk_end > data.len() {
            return false;
        }
        if !matches!(data[byte_offset + 4], 1..=4) {
            return false;
        }
        found_chunk = true;
    }
    found_chunk
}

// ─── Read Path ──────────────────────────────────────────────────────────────

impl McaFile {
    /// Parse an MCA region file from raw bytes.
    pub fn from_bytes(data: &[u8], region_x: i32, region_z: i32) -> Result<Self> {
        Self::from_bytes_with_limits(data, region_x, region_z, &DecodeLimits::default())
    }

    /// [`Self::from_bytes`] with each chunk decoded within `limits`.
    pub(crate) fn from_bytes_with_limits(
        data: &[u8],
        region_x: i32,
        region_z: i32,
        limits: &DecodeLimits,
    ) -> Result<Self> {
        if data.len() < 8192 {
            return Err("MCA file too small (< 8192 bytes)".into());
        }

        let mut chunks = Vec::with_capacity(1024);
        for _ in 0..1024 {
            chunks.push(None);
        }

        // Parse location table (first 4096 bytes)
        for i in 0..1024u32 {
            let offset = (i as usize) * 4;
            let loc_offset = ((data[offset] as u32) << 16)
                | ((data[offset + 1] as u32) << 8)
                | (data[offset + 2] as u32);
            let sector_count = data[offset + 3] as u32;

            if loc_offset < 2 || sector_count == 0 {
                continue;
            }

            let byte_offset = (loc_offset as usize) * 4096;
            if byte_offset + 5 > data.len() {
                continue;
            }

            // Read chunk header: 4-byte length + 1-byte compression type
            let chunk_len = ((data[byte_offset] as u32) << 24)
                | ((data[byte_offset + 1] as u32) << 16)
                | ((data[byte_offset + 2] as u32) << 8)
                | (data[byte_offset + 3] as u32);

            if chunk_len <= 1 {
                continue;
            }

            let compression_byte = data[byte_offset + 4];
            let compression = CompressionType::from_byte(compression_byte)?;

            let compressed_start = byte_offset + 5;
            let compressed_len = (chunk_len as usize) - 1;
            if compressed_start + compressed_len > data.len() {
                continue;
            }

            let compressed_data = &data[compressed_start..compressed_start + compressed_len];

            let nbt = decode_chunk(compressed_data, compression, limits)?;

            // Parse chunk data
            let chunk_x = (region_x * 32) + ((i % 32) as i32);
            let chunk_z = (region_z * 32) + ((i / 32) as i32);

            match parse_chunk_nbt(&nbt, chunk_x, chunk_z, false) {
                Ok(chunk) => {
                    chunks[i as usize] = Some(chunk);
                }
                Err(_e) => {
                    // Skip malformed chunks
                    continue;
                }
            }
        }

        Ok(McaFile {
            chunks,
            region_x,
            region_z,
        })
    }

    /// Parse an MCA file without known region coordinates (inferred from chunk data).
    pub fn from_bytes_auto(data: &[u8]) -> Result<Self> {
        // First pass: find any chunk to determine region coordinates
        let mut region_x = 0i32;
        let mut region_z = 0i32;
        let mut found = false;

        if data.len() < 8192 {
            return Err("MCA file too small (< 8192 bytes)".into());
        }

        for i in 0..1024u32 {
            let offset = (i as usize) * 4;
            let loc_offset = ((data[offset] as u32) << 16)
                | ((data[offset + 1] as u32) << 8)
                | (data[offset + 2] as u32);
            let sector_count = data[offset + 3] as u32;

            if loc_offset < 2 || sector_count == 0 {
                continue;
            }

            let byte_offset = (loc_offset as usize) * 4096;
            if byte_offset + 5 > data.len() {
                continue;
            }

            let chunk_len = ((data[byte_offset] as u32) << 24)
                | ((data[byte_offset + 1] as u32) << 16)
                | ((data[byte_offset + 2] as u32) << 8)
                | (data[byte_offset + 3] as u32);

            if chunk_len <= 1 {
                continue;
            }

            let compression_byte = data[byte_offset + 4];
            let compression = match CompressionType::from_byte(compression_byte) {
                Ok(c) => c,
                Err(_) => continue,
            };

            let compressed_start = byte_offset + 5;
            let compressed_len = (chunk_len as usize) - 1;
            if compressed_start + compressed_len > data.len() {
                continue;
            }

            let compressed_data = &data[compressed_start..compressed_start + compressed_len];
            let Ok(nbt) = decode_chunk(compressed_data, compression, &DecodeLimits::default())
            else {
                continue;
            };

            // Try to get xPos/zPos from chunk NBT
            if let (Ok(cx), Ok(cz)) = (nbt.get::<_, i32>("xPos"), nbt.get::<_, i32>("zPos")) {
                region_x = floor_div(cx, 32);
                region_z = floor_div(cz, 32);
                found = true;
                break;
            }
        }

        if !found {
            // Default to 0,0 if we can't determine
            region_x = 0;
            region_z = 0;
        }

        Self::from_bytes(data, region_x, region_z)
    }
}

/// The NBT of one chunk, decompressed and parsed within `limits`: region files
/// come from users, so neither sizes nor nesting can be trusted.
fn decode_chunk(
    data: &[u8],
    compression: CompressionType,
    limits: &DecodeLimits,
) -> Result<NbtCompound> {
    let inflated;
    let raw = match compression {
        CompressionType::Zlib => {
            inflated = inflate(ZlibDecoder::new(data), limits)?;
            &inflated[..]
        }
        CompressionType::Gzip => {
            inflated = inflate(GzDecoder::new(data), limits)?;
            &inflated[..]
        }
        CompressionType::Uncompressed => data,
        CompressionType::Lz4 => return Err("LZ4 compression is not supported".into()),
    };
    let mut nbt_limits = limits.nbt();
    // Every item takes at least a byte, so a longer collection cannot be real.
    // Without this, a few bytes could claim an array of several GiB.
    nbt_limits.max_collection_items = nbt_limits.max_collection_items.min(raw.len());
    match read_nbt_with_limits(&mut Cursor::new(raw), Endian::Big, nbt_limits)? {
        NbtValue::Compound(root) => Ok(root.into_quartz_nbt()),
        _ => Err(FormatError::Parse("root NBT is not a compound".into())),
    }
}

fn inflate(decoder: impl Read, limits: &DecodeLimits) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    BoundedReader::new(decoder, limits.max_decompressed_bytes).read_to_end(&mut out)?;
    Ok(out)
}

// A crop is used as a simulation input. A missing list is normal, but
// silently dropping an unreadable list can remove part of the circuit.
fn chunk_entries<T>(
    nbt: &NbtCompound,
    name: &str,
    strict: bool,
    parse: impl Fn(&NbtCompound) -> Result<T>,
) -> Result<Vec<T>> {
    let mut entries = Vec::new();
    let Some(tag) = nbt.inner().get(name) else {
        return Ok(entries);
    };
    let NbtTag::List(list) = tag else {
        if strict {
            return Err(format!("{name} is not a list").into());
        }
        return Ok(entries);
    };
    for tag in list.iter() {
        if let NbtTag::Compound(data) = tag {
            match parse(data) {
                Ok(entry) => entries.push(entry),
                Err(e) if strict => return Err(e),
                Err(_) => {}
            }
        } else if strict {
            return Err(format!("non-compound entry in {name} list").into());
        }
    }
    Ok(entries)
}

fn parse_chunk_nbt(
    nbt: &NbtCompound,
    chunk_x: i32,
    chunk_z: i32,
    strict: bool,
) -> Result<ChunkData> {
    let data_version = nbt.get::<_, i32>("DataVersion").unwrap_or(3700);

    // Status can be at root level or under "Status"
    let status = nbt
        .get::<_, &str>("Status")
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "minecraft:full".to_string());

    let x_pos = nbt.get::<_, i32>("xPos").unwrap_or(chunk_x);
    let z_pos = nbt.get::<_, i32>("zPos").unwrap_or(chunk_z);
    let y_pos = nbt.get::<_, i32>("yPos").unwrap_or(-4);

    // A section without blocks takes a few bytes here and 8 KiB once parsed.
    // `Y` is a byte, so a longer list only repeats sections.
    if let Ok(list) = nbt.get::<_, &NbtList>("sections") {
        if list.len() > 256 {
            return Err(format!("chunk has {} sections, at most 256 exist", list.len()).into());
        }
    }
    let sections = chunk_entries(nbt, "sections", strict, |tag| parse_section(tag, strict))?;
    let block_entities = chunk_entries(nbt, "block_entities", strict, |tag| {
        if strict {
            tag.get::<_, &str>("id")?;
            for key in ["x", "y", "z"] {
                tag.get::<_, i32>(key)?;
            }
        }
        parse_block_entity(tag)
    })?;
    // Since 1.17 these usually live in an entities/ region of their own.
    let entities = chunk_entries(nbt, "Entities", strict, |tag| {
        let e = Entity::from_nbt(tag)?;
        if strict
            && ![e.position.0, e.position.1, e.position.2]
                .into_iter()
                .all(f64::is_finite)
        {
            return Err(format!("non-finite position for {}", e.id).into());
        }
        Ok(e)
    })?;

    Ok(ChunkData {
        x: x_pos,
        z: z_pos,
        data_version,
        status,
        sections,
        block_entities,
        entities,
        y_pos,
    })
}

fn parse_section(section_nbt: &NbtCompound, strict: bool) -> Result<ChunkSection> {
    let y = section_nbt.get::<_, i8>("Y")?;

    // Parse block_states compound
    let block_states_compound = match section_nbt.get::<_, &NbtCompound>("block_states") {
        Ok(bs) => bs,
        Err(e) if strict && section_nbt.inner().contains_key("block_states") => {
            return Err(e.into())
        }
        Err(_) => {
            // No block_states = all air section
            return Ok(ChunkSection {
                y,
                palette: vec![BlockState::new("minecraft:air".to_string())],
                block_states: vec![0; 4096],
                biomes: section_nbt.get::<_, &NbtCompound>("biomes").ok().cloned(),
            });
        }
    };

    // Parse palette
    let palette = match block_states_compound.get::<_, &NbtList>("palette") {
        Ok(palette_list) => {
            let mut palette = Vec::new();
            for tag in palette_list.iter() {
                if let NbtTag::Compound(compound) = tag {
                    palette.push(BlockState::from_nbt(compound)?);
                } else if strict {
                    return Err("non-compound entry in block state palette".into());
                }
            }
            if strict && palette.is_empty() {
                return Err("empty block state palette".into());
            }
            palette
        }
        Err(e) if strict => return Err(e.into()),
        Err(_) => {
            vec![BlockState::new("minecraft:air".to_string())]
        }
    };

    // Parse packed block state data
    let block_states = if palette.len() <= 1 {
        // Single-entry palette, all blocks are index 0 (no data array needed)
        vec![0u16; 4096]
    } else {
        match block_states_compound.get::<_, &[i64]>("data") {
            Ok(packed_data) => {
                if strict {
                    let bits = ((palette.len() as f64).log2().ceil() as usize).max(4);
                    if packed_data.len() < 4096_usize.div_ceil(64 / bits) {
                        return Err("truncated packed block states".into());
                    }
                }
                let states = unpack_block_states(packed_data, palette.len());
                if strict && states.iter().any(|&i| usize::from(i) >= palette.len()) {
                    return Err("block state index outside palette".into());
                }
                states
            }
            Err(e) if strict => return Err(e.into()),
            Err(_) => vec![0u16; 4096],
        }
    };

    Ok(ChunkSection {
        y,
        palette,
        block_states,
        biomes: section_nbt.get::<_, &NbtCompound>("biomes").ok().cloned(),
    })
}

/// Build a `biomes` compound holding a single-entry palette of `biome` —
/// i.e. the whole 16x16x16 section is that one biome (no `data` array needed).
pub fn single_biome_compound(biome: &str) -> NbtCompound {
    let mut biomes = NbtCompound::new();
    let biome_palette = vec![NbtTag::String(biome.to_string())];
    biomes.insert("palette", NbtTag::List(NbtList::from(biome_palette)));
    biomes
}

/// Unpack block states from Minecraft's chunk format.
/// CRITICAL: Entries do NOT span across long boundaries (unlike Litematic).
/// Each i64 holds floor(64/bits_per_entry) entries, minimum 4 bits per entry.
pub fn unpack_block_states(packed: &[i64], palette_size: usize) -> Vec<u16> {
    let bits_per_entry = std::cmp::max(
        (palette_size as f64).log2().ceil() as u32,
        4, // Minecraft minimum is 4 bits per entry for chunk sections
    );

    let entries_per_long = 64 / bits_per_entry;
    let mask = (1u64 << bits_per_entry) - 1;

    let mut result = Vec::with_capacity(4096);

    for &long_val in packed {
        let long_unsigned = long_val as u64;
        for j in 0..entries_per_long {
            if result.len() >= 4096 {
                break;
            }
            let index = (long_unsigned >> (j * bits_per_entry)) & mask;
            result.push(index as u16);
        }
    }

    // Pad with 0 if we somehow have fewer than 4096
    result.resize(4096, 0);
    result
}

/// Pack block states into Minecraft's chunk format.
/// Entries do NOT span across long boundaries.
pub fn pack_block_states(indices: &[u16], palette_size: usize) -> Vec<i64> {
    if palette_size <= 1 {
        return Vec::new();
    }

    let bits_per_entry = std::cmp::max((palette_size as f64).log2().ceil() as u32, 4);

    let entries_per_long = 64 / bits_per_entry;
    let num_longs = 4096_usize.div_ceil(entries_per_long as usize);
    let mask = (1u64 << bits_per_entry) - 1;

    let mut packed = vec![0i64; num_longs];

    for (i, &index) in indices.iter().enumerate().take(4096) {
        let long_index = i / entries_per_long as usize;
        let bit_offset = (i % entries_per_long as usize) as u32 * bits_per_entry;
        let value = (index as u64) & mask;
        packed[long_index] |= (value << bit_offset) as i64;
    }

    packed
}

fn parse_block_entity(nbt: &NbtCompound) -> Result<BlockEntity> {
    let id = nbt
        .get::<_, &str>("id")
        .map(|s| s.to_string())
        .unwrap_or_default();

    let x = nbt.get::<_, i32>("x").unwrap_or(0);
    let y = nbt.get::<_, i32>("y").unwrap_or(0);
    let z = nbt.get::<_, i32>("z").unwrap_or(0);

    let mut block_entity = BlockEntity::new(id, (x, y, z));

    // Copy all NBT fields except x, y, z, id (those are handled separately)
    for (key, value) in nbt.inner() {
        match key.as_str() {
            "x" | "y" | "z" | "id" => continue,
            _ => {
                block_entity
                    .nbt_mut()
                    .insert(key.clone(), crate::utils::NbtValue::from_quartz_nbt(value));
            }
        }
    }

    Ok(block_entity)
}

// ─── Entity Region Files (1.17+) ────────────────────────────────────────────

/// Data from a single chunk in an entity region file.
/// Since 1.17+, entities are stored in separate `entities/r.x.z.mca` files.
#[derive(Debug, Clone)]
pub struct EntityChunkData {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub entities: Vec<Entity>,
}

/// Parse entity chunks from an MCA file (entities/r.x.z.mca format).
/// Uses the same binary MCA format but chunk NBT structure is:
/// { DataVersion: int, Position: int[2], Entities: list<compound> }
pub fn parse_entity_mca(data: &[u8], region_x: i32, region_z: i32) -> Result<Vec<EntityChunkData>> {
    parse_entity_mca_with_limits(data, region_x, region_z, &DecodeLimits::default())
}

/// [`parse_entity_mca`] with each chunk decoded within `limits`.
pub(crate) fn parse_entity_mca_with_limits(
    data: &[u8],
    region_x: i32,
    region_z: i32,
    limits: &DecodeLimits,
) -> Result<Vec<EntityChunkData>> {
    if data.len() < 8192 {
        return Err("Entity MCA file too small (< 8192 bytes)".into());
    }

    let mut result = Vec::new();

    for i in 0..1024u32 {
        let offset = (i as usize) * 4;
        let loc_offset = ((data[offset] as u32) << 16)
            | ((data[offset + 1] as u32) << 8)
            | (data[offset + 2] as u32);
        let sector_count = data[offset + 3] as u32;

        if loc_offset < 2 || sector_count == 0 {
            continue;
        }

        let byte_offset = (loc_offset as usize) * 4096;
        if byte_offset + 5 > data.len() {
            continue;
        }

        let chunk_len = ((data[byte_offset] as u32) << 24)
            | ((data[byte_offset + 1] as u32) << 16)
            | ((data[byte_offset + 2] as u32) << 8)
            | (data[byte_offset + 3] as u32);

        if chunk_len <= 1 {
            continue;
        }

        let compression_byte = data[byte_offset + 4];
        let compression = match CompressionType::from_byte(compression_byte) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let compressed_start = byte_offset + 5;
        let compressed_len = (chunk_len as usize) - 1;
        if compressed_start + compressed_len > data.len() {
            continue;
        }

        let compressed_data = &data[compressed_start..compressed_start + compressed_len];
        let Ok(nbt) = decode_chunk(compressed_data, compression, limits) else {
            continue;
        };

        // Entity chunk NBT: Position is int array [chunkX, chunkZ]
        let (chunk_x, chunk_z) = if let Ok(pos) = nbt.get::<_, &[i32]>("Position") {
            if pos.len() >= 2 {
                (pos[0], pos[1])
            } else {
                let cx = (region_x * 32) + ((i % 32) as i32);
                let cz = (region_z * 32) + ((i / 32) as i32);
                (cx, cz)
            }
        } else {
            let cx = (region_x * 32) + ((i % 32) as i32);
            let cz = (region_z * 32) + ((i / 32) as i32);
            (cx, cz)
        };

        let mut entities = Vec::new();
        if let Ok(entity_list) = nbt.get::<_, &NbtList>("Entities") {
            for entity_tag in entity_list.iter() {
                if let NbtTag::Compound(entity_nbt) = entity_tag {
                    if let Ok(entity) = Entity::from_nbt(entity_nbt) {
                        entities.push(entity);
                    }
                }
            }
        }

        if !entities.is_empty() {
            result.push(EntityChunkData {
                chunk_x,
                chunk_z,
                entities,
            });
        }
    }

    Ok(result)
}

/// Build entity chunk NBT for writing to entity region files.
fn build_entity_chunk_nbt(chunk: &EntityChunkData, data_version: i32) -> NbtCompound {
    let mut root = NbtCompound::new();

    root.insert("DataVersion", NbtTag::Int(data_version));
    root.insert(
        "Position",
        NbtTag::IntArray(vec![chunk.chunk_x, chunk.chunk_z]),
    );

    let entity_tags: Vec<NbtTag> = chunk.entities.iter().map(|e| e.to_nbt()).collect();
    root.insert("Entities", NbtTag::List(NbtList::from(entity_tags)));

    root
}

/// Write entity chunks to an MCA file (entities/r.x.z.mca format).
pub fn write_entity_mca(
    chunks: &[EntityChunkData],
    _region_x: i32,
    _region_z: i32,
    data_version: i32,
) -> Result<Vec<u8>> {
    let mut parts = chunks
        .iter()
        .map(|chunk| {
            compress_chunk(
                chunk_slot(chunk.chunk_x, chunk.chunk_z),
                &build_entity_chunk_nbt(chunk, data_version),
            )
        })
        .collect::<Result<Vec<_>>>()?;

    // Sort by index for deterministic output
    parts.sort_by_key(|(idx, _)| *idx);
    assemble_mca(&parts)
}

// ─── Write Path ─────────────────────────────────────────────────────────────

impl McaFile {
    /// Write the MCA file to bytes.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let present: Vec<(u32, &ChunkData)> = (0u32..)
            .zip(&self.chunks)
            .filter_map(|(i, chunk)| Some((i, chunk.as_ref()?)))
            .collect();
        let compress = |&(i, chunk): &(u32, &ChunkData)| compress_chunk(i, &build_chunk_nbt(chunk));
        #[cfg(not(target_arch = "wasm32"))]
        let chunks: Result<Vec<_>> = {
            use rayon::prelude::*;
            present.par_iter().map(compress).collect()
        };
        #[cfg(target_arch = "wasm32")]
        let chunks: Result<Vec<_>> = present.iter().map(compress).collect();
        assemble_mca(&chunks?)
    }
}

/// A chunk's slot and its zlib-compressed NBT.
type CompressedChunk = (u32, Vec<u8>);

fn compress_chunk(index: u32, nbt: &NbtCompound) -> Result<CompressedChunk> {
    let mut nbt_bytes = Vec::new();
    quartz_nbt::io::write_nbt(&mut nbt_bytes, None, nbt, Flavor::Uncompressed)?;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&nbt_bytes)?;
    Ok((index, encoder.finish()?))
}

/// Lay chunks out as a region file: 8 KiB of tables, then 4 KiB sectors.
fn assemble_mca(chunks: &[CompressedChunk]) -> Result<Vec<u8>> {
    // Location table, then the (zero) timestamp table.
    let mut file = vec![0u8; 8192];
    for (index, compressed) in chunks {
        let first_sector = (file.len() / 4096) as u32;
        // 4-byte length prefix + compression type + payload
        let sector_count = (5 + compressed.len()).div_ceil(4096);
        let sector_count = u8::try_from(sector_count)
            .map_err(|_| format!("chunk {index} is too large for a region file"))?;

        let entry = *index as usize * 4;
        file[entry..entry + 3].copy_from_slice(&first_sector.to_be_bytes()[1..]);
        file[entry + 3] = sector_count;

        file.extend_from_slice(&(compressed.len() as u32 + 1).to_be_bytes());
        file.push(2); // zlib
        file.extend_from_slice(compressed);
        file.resize(file.len().next_multiple_of(4096), 0);
    }
    Ok(file)
}

fn build_chunk_nbt(chunk: &ChunkData) -> NbtCompound {
    let mut root = NbtCompound::new();

    root.insert("DataVersion", NbtTag::Int(chunk.data_version));
    root.insert("xPos", NbtTag::Int(chunk.x));
    root.insert("yPos", NbtTag::Int(chunk.y_pos));
    root.insert("zPos", NbtTag::Int(chunk.z));
    root.insert("Status", NbtTag::String(chunk.status.clone()));

    // Build sections
    let mut section_list = Vec::new();
    for section in &chunk.sections {
        section_list.push(NbtTag::Compound(build_section_nbt(
            section,
            chunk.data_version,
        )));
    }
    root.insert("sections", NbtTag::List(NbtList::from(section_list)));

    // Block entities
    let mut be_list = Vec::new();
    for be in &chunk.block_entities {
        let mut be_nbt = be.to_nbt();
        be_nbt.insert("x", NbtTag::Int(be.position.0));
        be_nbt.insert("y", NbtTag::Int(be.position.1));
        be_nbt.insert("z", NbtTag::Int(be.position.2));
        be_nbt.insert("id", NbtTag::String(be.id.to_string()));
        be_list.push(NbtTag::Compound(be_nbt));
    }
    root.insert("block_entities", NbtTag::List(NbtList::from(be_list)));

    // Heightmaps (required by MC 1.18+ for status "minecraft:full")
    root.insert("Heightmaps", NbtTag::Compound(compute_heightmaps(chunk)));

    // isLightOn = 0: tell Minecraft to recalculate lighting on load
    root.insert("isLightOn", NbtTag::Byte(0));

    root
}

fn compute_heightmaps(chunk: &ChunkData) -> NbtCompound {
    let world_min_y = chunk.y_pos * 16;
    let mut motion_blocking = vec![0i32; 256];
    let mut world_surface = vec![0i32; 256];

    // Sort sections by Y descending so we scan from top down
    let mut sorted_sections: Vec<&ChunkSection> = chunk.sections.iter().collect();
    sorted_sections.sort_by_key(|section| std::cmp::Reverse(section.y));

    for lz in 0..16usize {
        for lx in 0..16usize {
            let col_idx = lz * 16 + lx;

            'outer: for section in &sorted_sections {
                let section_base_y = (section.y as i32) * 16;
                for ly in (0..16i32).rev() {
                    let block_idx = (ly * 256 + lz as i32 * 16 + lx as i32) as usize;
                    let palette_idx = section.block_states[block_idx] as usize;
                    if palette_idx >= section.palette.len() {
                        continue;
                    }
                    let name = &section.palette[palette_idx].name;
                    if !crate::universal_schematic::is_air(name.as_str()) {
                        let world_y = section_base_y + ly;
                        let hm_value = world_y - world_min_y + 1;
                        motion_blocking[col_idx] = hm_value;
                        world_surface[col_idx] = hm_value;
                        break 'outer;
                    }
                }
            }
        }
    }

    let mut heightmaps = NbtCompound::new();
    heightmaps.insert(
        "MOTION_BLOCKING",
        NbtTag::LongArray(pack_heightmap(&motion_blocking)),
    );
    heightmaps.insert(
        "WORLD_SURFACE",
        NbtTag::LongArray(pack_heightmap(&world_surface)),
    );
    heightmaps
}

/// Pack 256 heightmap values into a long array (9 bits per entry, entries don't span longs).
fn pack_heightmap(values: &[i32]) -> Vec<i64> {
    let bits_per_entry: usize = 9;
    let entries_per_long = 64 / bits_per_entry; // 7
    let num_longs = 256_usize.div_ceil(entries_per_long); // 37
    let mask = (1u64 << bits_per_entry) - 1;

    let mut packed = vec![0i64; num_longs];

    for (i, &value) in values.iter().enumerate().take(256) {
        let long_index = i / entries_per_long;
        let bit_offset = (i % entries_per_long) * bits_per_entry;
        let v = (value as u64) & mask;
        packed[long_index] |= (v << bit_offset) as i64;
    }

    packed
}

fn build_section_nbt(section: &ChunkSection, data_version: i32) -> NbtCompound {
    let mut section_nbt = NbtCompound::new();
    section_nbt.insert("Y", NbtTag::Byte(section.y));

    // Block states
    let mut block_states_compound = NbtCompound::new();

    // Palette (`Name`/`Properties`, or `id`/`properties` from data version 5006)
    let palette_nbt: Vec<NbtTag> = section
        .palette
        .iter()
        .map(|bs| bs.to_nbt_for_data_version(data_version))
        .collect();
    block_states_compound.insert("palette", NbtTag::List(NbtList::from(palette_nbt)));

    // Packed data (only if palette has more than 1 entry)
    if section.palette.len() > 1 {
        let packed = pack_block_states(&section.block_states, section.palette.len());
        block_states_compound.insert("data", NbtTag::LongArray(packed));
    }

    section_nbt.insert("block_states", NbtTag::Compound(block_states_compound));

    // Biomes (required for MC to accept chunks): preserve any parsed biome
    // data verbatim; otherwise fall back to a single-entry plains palette.
    let biomes = match &section.biomes {
        Some(b) => b.clone(),
        None => single_biome_compound("minecraft:plains"),
    };
    section_nbt.insert("biomes", NbtTag::Compound(biomes));

    section_nbt
}

// ─── Lazy Read Path ─────────────────────────────────────────────────────────

/// Lazily reads chunks from an MCA region file. Parses only the 4 KiB
/// location header up front; each chunk payload is seeked, decompressed,
/// and NBT-parsed on demand. Peak memory ≈ one decompressed chunk.
pub struct RegionReader<R: Read + Seek> {
    reader: R,
    region_x: i32,
    region_z: i32,
    /// (local index 0..1024, absolute byte offset) for present chunks.
    locations: Vec<(u32, u64)>,
    limits: DecodeLimits,
}

impl<R: Read + Seek> RegionReader<R> {
    pub fn new(mut reader: R, region_x: i32, region_z: i32) -> Result<Self> {
        let mut header = [0u8; 4096];
        reader
            .read_exact(&mut header)
            .map_err(|_| "MCA file too small (< 4096 byte header)")?;
        let mut locations = Vec::new();
        for i in 0..1024u32 {
            let o = (i as usize) * 4;
            let loc =
                ((header[o] as u32) << 16) | ((header[o + 1] as u32) << 8) | (header[o + 2] as u32);
            let sector_count = header[o + 3];
            if loc >= 2 && sector_count > 0 {
                locations.push((i, (loc as u64) * 4096));
            }
        }
        Ok(Self {
            reader,
            region_x,
            region_z,
            locations,
            limits: DecodeLimits::default(),
        })
    }

    /// Decode each chunk within `limits`.
    pub(crate) fn with_limits(mut self, limits: &DecodeLimits) -> Self {
        self.limits = limits.clone();
        self
    }

    /// Like `new`, but infers region coordinates from the first parseable
    /// chunk's xPos/zPos (mirrors `McaFile::from_bytes_auto`).
    pub fn new_auto(reader: R) -> Result<Self> {
        let mut rr = Self::new(reader, 0, 0)?;
        let indices: Vec<u32> = rr.locations.iter().map(|(i, _)| *i).collect();
        for i in indices {
            if let Ok(Some(nbt)) = rr.read_chunk_nbt_at(i) {
                if let (Ok(cx), Ok(cz)) = (nbt.get::<_, i32>("xPos"), nbt.get::<_, i32>("zPos")) {
                    rr.region_x = floor_div(cx, 32);
                    rr.region_z = floor_div(cz, 32);
                    return Ok(rr);
                }
            }
        }
        Err("Could not determine region coordinates from MCA data".into())
    }

    pub fn region_position(&self) -> (i32, i32) {
        (self.region_x, self.region_z)
    }

    /// Chunk coordinates present in the location table (may include chunks
    /// that later fail to parse).
    pub fn chunk_positions(&self) -> Vec<(i32, i32)> {
        self.locations
            .iter()
            .map(|(i, _)| {
                (
                    self.region_x * 32 + (*i % 32) as i32,
                    self.region_z * 32 + (*i / 32) as i32,
                )
            })
            .collect()
    }

    /// Read and parse one chunk by absolute chunk coordinates.
    /// Ok(None) if the chunk is absent from this region.
    pub fn read_chunk(&mut self, cx: i32, cz: i32) -> Result<Option<ChunkData>> {
        self.read_chunk_impl(cx, cz, false)
    }

    /// A bounded import cannot silently discard a malformed entity, block
    /// entity or section inside the selected chunks.
    pub(crate) fn read_chunk_for_crop(&mut self, cx: i32, cz: i32) -> Result<Option<ChunkData>> {
        self.read_chunk_impl(cx, cz, true)
    }

    fn read_chunk_impl(&mut self, cx: i32, cz: i32, strict: bool) -> Result<Option<ChunkData>> {
        let local_x = cx - self.region_x * 32;
        let local_z = cz - self.region_z * 32;
        if !(0..32).contains(&local_x) || !(0..32).contains(&local_z) {
            return Ok(None);
        }
        let index = (local_z * 32 + local_x) as u32;
        debug_assert!(index < 1024, "local chunk index out of range");
        match self.read_chunk_nbt_at(index)? {
            None => Ok(None),
            Some(nbt) => Ok(Some(parse_chunk_nbt(&nbt, cx, cz, strict)?)),
        }
    }

    /// Seek to a chunk payload, decompress, and parse the raw NBT.
    fn read_chunk_nbt_at(&mut self, index: u32) -> Result<Option<quartz_nbt::NbtCompound>> {
        let offset = match self.locations.iter().find(|(i, _)| *i == index) {
            Some((_, off)) => *off,
            None => return Ok(None),
        };
        self.reader.seek(SeekFrom::Start(offset))?;
        let mut head = [0u8; 5];
        self.reader.read_exact(&mut head)?;
        let chunk_len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        if chunk_len <= 1 {
            return Ok(None);
        }
        // A region table has one byte for the sector count. Reject a
        // larger inline payload before allocating from an invalid header.
        if chunk_len > 255 * 4096 - 4 {
            return Err("chunk length exceeds the MCA sector limit".into());
        }
        let compression = CompressionType::from_byte(head[4])?;
        let mut compressed = vec![0u8; (chunk_len as usize) - 1];
        self.reader.read_exact(&mut compressed)?;
        decode_chunk(&compressed, compression, &self.limits).map(Some)
    }
}

// ─── Utility ────────────────────────────────────────────────────────────────

/// Floor division that handles negative numbers correctly.
/// Rust's integer division truncates toward zero, but we need toward negative infinity.
pub fn floor_div(a: i32, b: i32) -> i32 {
    let d = a / b;
    let r = a % b;
    if (r != 0) && ((r ^ b) < 0) {
        d - 1
    } else {
        d
    }
}

/// Where a chunk's entry sits in its region file's header tables.
pub(crate) fn chunk_slot(chunk_x: i32, chunk_z: i32) -> u32 {
    (floor_mod(chunk_x, 32) + floor_mod(chunk_z, 32) * 32) as u32
}

/// Floor modulo that handles negative numbers correctly.
pub fn floor_mod(a: i32, b: i32) -> i32 {
    ((a % b) + b) % b
}

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use smol_str::SmolStr;

    /// A region file whose first chunk holds `chunk`, zlib-compressed.
    fn region_with_chunk(chunk: &[u8]) -> Vec<u8> {
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
        zlib.write_all(chunk).unwrap();
        let payload = zlib.finish().unwrap();
        let sectors = (payload.len() + 5).div_ceil(4096);
        let mut mca = vec![0; 8192];
        mca[..4].copy_from_slice(&[0, 0, 2, u8::try_from(sectors).unwrap()]);
        mca.extend((payload.len() as u32 + 1).to_be_bytes());
        mca.push(CompressionType::Zlib as u8);
        mca.extend(payload);
        mca.resize(8192 + sectors * 4096, 0);
        mca
    }

    /// Every way into a region file must turn `chunk` down without panicking.
    fn assert_chunk_refused(chunk: &[u8], why: &str) {
        let mca = region_with_chunk(chunk);
        assert!(is_mca(&mca));
        let error = McaFile::from_bytes(&mca, 0, 0).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        let error = McaFile::from_bytes_auto(&mca).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        let mut reader = RegionReader::new(Cursor::new(&mca), 0, 0).unwrap();
        let error = reader.read_chunk(0, 0).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
        assert!(RegionReader::new_auto(Cursor::new(&mca)).is_err());
        // Entity files skip the chunks they cannot read.
        assert!(parse_entity_mca(&mca, 0, 0).unwrap().is_empty());
    }

    #[test]
    fn deeply_nested_chunks_are_refused() {
        const DEPTH: usize = 200_000;
        let compounds = [&b"\x0a\0\0"[..], &b"\x0a\0\x01a".repeat(DEPTH)].concat();
        let lists = [
            &b"\x0a\0\0\x09\0\x01a"[..],
            &b"\x09\0\0\0\x01".repeat(DEPTH),
        ]
        .concat();
        for chunk in [compounds, lists] {
            assert_chunk_refused(&chunk, "NBT depth limit exceeded");
        }
    }

    #[test]
    fn chunk_array_lengths_are_not_trusted() {
        // Byte array, list of bytes, int array, long array.
        for kind in [&b"\x07"[..], b"\x09", b"\x0b", b"\x0c"] {
            for (len, why) in [
                (-1, "negative NBT collection length"),
                (i32::MIN, "negative NBT collection length"),
                // 4 GiB of longs, within the limit for a whole file.
                (536_870_912, "NBT collection limit exceeded"),
                (i32::MAX, "NBT collection limit exceeded"),
            ] {
                let mut chunk = [&b"\x0a\0\0"[..], kind, b"\0\x01a"].concat();
                if kind == b"\x09" {
                    chunk.push(1);
                }
                chunk.extend(i32::to_be_bytes(len));
                chunk.push(0);
                assert_chunk_refused(&chunk, why);
            }
        }
    }

    #[test]
    fn chunk_decompression_is_bounded() {
        let mca = make_single_chunk_mca(0, 0, 0).to_bytes().unwrap();
        let len = u32::from_be_bytes(mca[8192..8196].try_into().unwrap()) as usize;
        let packed = &mca[8197..8196 + len];
        let mut limits = DecodeLimits::default();
        assert!(decode_chunk(packed, CompressionType::Zlib, &limits).is_ok());
        limits.max_decompressed_bytes = 100;
        let error = decode_chunk(packed, CompressionType::Zlib, &limits).unwrap_err();
        assert!(
            error.to_string().contains("decompressed byte limit"),
            "{error}"
        );
    }

    #[test]
    fn a_crop_must_not_discard_malformed_chunk_entries() {
        let mut chunk = NbtCompound::new();
        assert!(parse_chunk_nbt(&chunk, 0, 0, true).is_ok());
        for key in ["sections", "block_entities", "Entities"] {
            for bad in [
                NbtTag::Int(0),
                NbtTag::List(NbtList::from(vec![NbtTag::Int(1)])),
                NbtTag::List(NbtList::from(vec![NbtTag::Compound(NbtCompound::new())])),
            ] {
                chunk.insert(key, bad);
                assert!(parse_chunk_nbt(&chunk, 0, 0, true).is_err(), "{key}");
                assert!(parse_chunk_nbt(&chunk, 0, 0, false).is_ok());
            }
            chunk = NbtCompound::new();
        }
    }

    #[test]
    fn a_crop_must_not_replace_bad_block_states_with_air() {
        let mut section = NbtCompound::new();
        section.insert("Y", 0_i8);
        // A section with only lighting or biomes may omit block_states.
        assert!(parse_section(&section, true).is_ok());
        let mut states = NbtCompound::new();
        let mut air = NbtCompound::new();
        air.insert("Name", "minecraft:air");
        let mut stone = NbtCompound::new();
        stone.insert("Name", "minecraft:stone");
        states.insert(
            "palette",
            NbtList::from(vec![NbtTag::Compound(air), NbtTag::Compound(stone)]),
        );
        for data in [vec![0_i64; 255], vec![2; 256]] {
            states.insert("data", NbtTag::LongArray(data));
            section.insert("block_states", states.clone());
            assert!(parse_section(&section, true).is_err());
            assert!(parse_section(&section, false).is_ok());
        }
    }

    // ─── Floor division / modulo ────────────────────────────────────────────

    #[test]
    fn test_floor_div() {
        assert_eq!(floor_div(7, 32), 0);
        assert_eq!(floor_div(32, 32), 1);
        assert_eq!(floor_div(-1, 32), -1);
        assert_eq!(floor_div(-32, 32), -1);
        assert_eq!(floor_div(-33, 32), -2);
        assert_eq!(floor_div(0, 32), 0);
    }

    #[test]
    fn test_floor_mod() {
        assert_eq!(floor_mod(0, 32), 0);
        assert_eq!(floor_mod(1, 32), 1);
        assert_eq!(floor_mod(31, 32), 31);
        assert_eq!(floor_mod(32, 32), 0);
        assert_eq!(floor_mod(-1, 32), 31);
        assert_eq!(floor_mod(-32, 32), 0);
    }

    // ─── Chunk index formula: spec says (x & 31) + (z & 31) * 32 ───────────

    #[test]
    fn test_chunk_index_formula() {
        // Spec: headerIndex = (x & 31) + (z & 31) * 32
        assert_eq!(chunk_slot(0, 0), 0);
        assert_eq!(chunk_slot(1, 0), 1);
        assert_eq!(chunk_slot(0, 1), 32);
        assert_eq!(chunk_slot(31, 31), 1023);
        assert_eq!(chunk_slot(5, 10), 325);
        // Chunks of other regions, negative ones included
        assert_eq!(chunk_slot(32 + 5, -32 + 10), 325);
        assert_eq!(chunk_slot(-1, -1), 1023);

        // Verify our read path mapping matches: i % 32 = x, i / 32 = z
        for i in 0..1024u32 {
            let x = i % 32;
            let z = i / 32;
            assert_eq!((x & 31) + (z & 31) * 32, i);
        }
    }

    // ─── Block state packing: spec says entries don't span longs ────────────

    #[test]
    fn test_pack_unpack_roundtrip() {
        let mut indices = vec![0u16; 4096];
        indices[0] = 1;
        indices[1] = 2;
        indices[15] = 3;
        indices[256] = 4;
        indices[4095] = 5;

        let palette_size = 6;
        let packed = pack_block_states(&indices, palette_size);
        let unpacked = unpack_block_states(&packed, palette_size);

        assert_eq!(indices, unpacked);
    }

    #[test]
    fn test_pack_unpack_4bit_minimum() {
        // Spec: minimum 4 bits per entry even for small palettes (2-16 entries)
        // Palette of 3 entries: ceil(log2(3)) = 2, but minimum is 4
        let mut indices = vec![0u16; 4096];
        indices[0] = 2;
        indices[100] = 1;

        let palette_size = 3;
        let packed = pack_block_states(&indices, palette_size);

        // With 4 bits per entry, 16 entries per long, need 256 longs
        assert_eq!(packed.len(), 256);

        let unpacked = unpack_block_states(&packed, palette_size);
        assert_eq!(indices, unpacked);
    }

    #[test]
    fn test_pack_unpack_exact_4bit_palette() {
        // Exactly 16 entries: needs exactly 4 bits, 16 entries per long, 256 longs
        let indices: Vec<u16> = (0..4096).map(|i| i % 16).collect();

        let palette_size = 16;
        let packed = pack_block_states(&indices, palette_size);
        assert_eq!(packed.len(), 256); // 4096 / 16 entries_per_long
        let unpacked = unpack_block_states(&packed, palette_size);
        assert_eq!(indices, unpacked);
    }

    #[test]
    fn test_pack_unpack_5bit() {
        // 17-32 entries: needs 5 bits, floor(64/5)=12 entries per long
        let indices: Vec<u16> = (0..4096).map(|i| i % 32).collect();

        let palette_size = 32;
        let packed = pack_block_states(&indices, palette_size);
        // 5 bits per entry, 12 entries per long, ceil(4096/12)=342 longs
        assert_eq!(packed.len(), 342);
        let unpacked = unpack_block_states(&packed, palette_size);
        assert_eq!(indices, unpacked);
    }

    #[test]
    fn test_pack_unpack_6bit() {
        // 33-64 entries: needs 6 bits, floor(64/6)=10 entries per long
        let indices: Vec<u16> = (0..4096).map(|i| i % 64).collect();

        let palette_size = 64;
        let packed = pack_block_states(&indices, palette_size);
        // 6 bits, 10 entries/long, ceil(4096/10) = 410
        assert_eq!(packed.len(), 410);
        let unpacked = unpack_block_states(&packed, palette_size);
        assert_eq!(indices, unpacked);
    }

    #[test]
    fn test_pack_unpack_8bit() {
        // 129-256 entries: needs 8 bits, floor(64/8)=8 entries per long
        let indices: Vec<u16> = (0..4096).map(|i| i % 256).collect();

        let palette_size = 256;
        let packed = pack_block_states(&indices, palette_size);
        assert_eq!(packed.len(), 512); // 4096 / 8
        let unpacked = unpack_block_states(&packed, palette_size);
        assert_eq!(indices, unpacked);
    }

    #[test]
    fn test_pack_unpack_12bit_max() {
        // Max palette 4096 entries: 12 bits, floor(64/12)=5 entries per long
        let indices: Vec<u16> = (0..4096).collect();

        let palette_size = 4096;
        let packed = pack_block_states(&indices, palette_size);
        // 12 bits, 5 entries/long, ceil(4096/5) = 820
        assert_eq!(packed.len(), 820);
        let unpacked = unpack_block_states(&packed, palette_size);
        assert_eq!(indices, unpacked);
    }

    #[test]
    fn test_entries_dont_span_long_boundaries() {
        // Key spec invariant: entries do NOT span across i64 boundaries.
        // With 5 bits per entry, 12 fit in a long (60 bits used, 4 bits padding).
        // If entries DID span, 64/5 = 12.8, so 12 full + 1 partial would span.
        let palette_size = 32; // 5 bits
        let entries_per_long = 64 / 5; // 12
        assert_eq!(entries_per_long, 12);
        let wasted_bits = 64 - entries_per_long * 5; // 4 padding bits
        assert_eq!(wasted_bits, 4);

        // Set entry at boundary: index 11 is last in first long, index 12 is first in second
        let mut indices = vec![0u16; 4096];
        indices[11] = 31; // max for 5-bit
        indices[12] = 31;

        let packed = pack_block_states(&indices, palette_size);

        // Verify first long: entry 11 at bits 55..59, leaving bits 60..63 as padding
        let first_long = packed[0] as u64;
        let entry_11 = (first_long >> (11 * 5)) & 0x1F;
        assert_eq!(entry_11, 31);
        // Bits 60..63 should be zero (padding)
        let padding_bits = first_long >> 60;
        assert_eq!(padding_bits, 0);

        // Second long: entry 12 at bits 0..4
        let second_long = packed[1] as u64;
        let entry_12 = second_long & 0x1F;
        assert_eq!(entry_12, 31);

        let unpacked = unpack_block_states(&packed, palette_size);
        assert_eq!(indices, unpacked);
    }

    #[test]
    fn test_single_palette_no_data() {
        // Spec: single-block sections omit the data field
        let packed = pack_block_states(&[0u16; 4096], 1);
        assert!(packed.is_empty());
    }

    // ─── MCA header / detection ─────────────────────────────────────────────

    #[test]
    fn test_is_mca_detection() {
        // Empty data
        assert!(!is_mca(&[]));
        // Too small (must be >= 8192 bytes per spec: two 4KiB tables)
        assert!(!is_mca(&[0; 100]));
        assert!(!is_mca(&[0; 8191]));
        // Valid header but all-zero location entries = no chunks
        assert!(!is_mca(&[0; 8192]));

        // Valid: one location entry at offset 2 with a complete chunk record.
        let mut data = vec![0u8; 8192 + 4096];
        // Location entry 0: 3-byte BE offset = 2, 1-byte sector count = 1.
        data[0] = 0;
        data[1] = 0;
        data[2] = 2;
        data[3] = 1;
        // Chunk record: BE length includes one compression byte plus payload.
        data[8192..8196].copy_from_slice(&2u32.to_be_bytes());
        data[8196] = CompressionType::Zlib as u8;
        data[8197] = 0;
        assert!(is_mca(&data));
    }

    #[test]
    fn test_is_mca_rejects_offset_less_than_2() {
        // Offset < 2 is invalid (sectors 0-1 are the headers)
        let mut data = vec![0u8; 8192 + 4096];
        // offset=1 means pointing into timestamp table — invalid
        data[0] = 0;
        data[1] = 0;
        data[2] = 1;
        data[3] = 1;
        assert!(!is_mca(&data));
    }

    // ─── MCA binary layout ──────────────────────────────────────────────────

    #[test]
    fn test_mca_header_layout() {
        // Spec: bytes 0x00-0x0FFF = location table, 0x1000-0x1FFF = timestamp table
        let mca = make_single_chunk_mca(0, 0, 0);
        let bytes = mca.to_bytes().unwrap();

        // File must be at least 8192 (header) + some data sectors
        assert!(bytes.len() >= 8192 + 4096);
        // File size must be a multiple of 4096 (sector-aligned)
        assert_eq!(bytes.len() % 4096, 0);

        // Location entry 0 should point to sector 2 (byte 0x2000)
        let offset = ((bytes[0] as u32) << 16) | ((bytes[1] as u32) << 8) | (bytes[2] as u32);
        let sector_count = bytes[3];
        assert_eq!(offset, 2);
        assert!(sector_count >= 1);

        // All other location entries should be zero (only one chunk)
        for i in 1..1024 {
            let off = i * 4;
            let loc = ((bytes[off] as u32) << 16)
                | ((bytes[off + 1] as u32) << 8)
                | (bytes[off + 2] as u32);
            let cnt = bytes[off + 3];
            assert_eq!(loc, 0, "slot {} should have offset 0", i);
            assert_eq!(cnt, 0, "slot {} should have count 0", i);
        }
    }

    #[test]
    fn test_mca_chunk_data_layout() {
        // Spec: chunk data starts with 4-byte BE length + 1-byte compression type + compressed data
        let mca = make_single_chunk_mca(0, 0, 0);
        let bytes = mca.to_bytes().unwrap();

        // Chunk data starts at sector 2 = byte 8192
        let data_start = 8192;

        // 4-byte big-endian length (payload size = compressed_data_len + 1 for compression byte)
        let length = ((bytes[data_start] as u32) << 24)
            | ((bytes[data_start + 1] as u32) << 16)
            | ((bytes[data_start + 2] as u32) << 8)
            | (bytes[data_start + 3] as u32);

        assert!(length > 1, "length must include at least compression byte");

        // Compression type byte
        let compression = bytes[data_start + 4];
        assert_eq!(compression, 2, "should be zlib (type 2)");

        // Compressed data length = length - 1 (subtract compression byte)
        let compressed_len = (length - 1) as usize;
        assert!(compressed_len > 0);

        // Verify the compressed data can be decompressed
        let compressed = &bytes[data_start + 5..data_start + 5 + compressed_len];
        let nbt =
            decode_chunk(compressed, CompressionType::Zlib, &DecodeLimits::default()).unwrap();
        assert!(nbt.get::<_, i32>("DataVersion").is_ok());
    }

    #[test]
    fn test_mca_sector_alignment() {
        // Spec: "Minecraft always pads the last chunk's data to be a multiple-of-4096B"
        let mca = make_single_chunk_mca(0, 0, 0);
        let bytes = mca.to_bytes().unwrap();

        assert_eq!(bytes.len() % 4096, 0, "file size must be 4096-byte aligned");

        // Verify sector count in location table matches actual data
        let offset = ((bytes[0] as u32) << 16) | ((bytes[1] as u32) << 8) | (bytes[2] as u32);
        let sector_count = bytes[3] as usize;

        let chunk_data_start = (offset as usize) * 4096;
        let chunk_data_end = chunk_data_start + sector_count * 4096;
        assert!(chunk_data_end <= bytes.len());
    }

    // ─── Chunk indexing: multiple chunks at different locations ──────────────

    #[test]
    fn test_mca_multiple_chunks_indexing() {
        // Place chunks at specific indices matching spec formula: (x & 31) + (z & 31) * 32
        let mut chunks: Vec<Option<ChunkData>> = (0..1024).map(|_| None).collect();

        // Chunk at local (0, 0) → index 0
        chunks[0] = Some(make_chunk(0, 0));
        // Chunk at local (5, 3) → index 5 + 3*32 = 101
        chunks[101] = Some(make_chunk(5, 3));
        // Chunk at local (31, 31) → index 31 + 31*32 = 1023
        chunks[1023] = Some(make_chunk(31, 31));

        let mca = McaFile {
            chunks,
            region_x: 0,
            region_z: 0,
        };

        let bytes = mca.to_bytes().unwrap();
        let mca2 = McaFile::from_bytes(&bytes, 0, 0).unwrap();

        // Verify chunks are at correct indices
        assert!(mca2.chunks[0].is_some());
        assert!(mca2.chunks[101].is_some());
        assert!(mca2.chunks[1023].is_some());

        // Verify positions
        assert_eq!(mca2.chunks[0].as_ref().unwrap().x, 0);
        assert_eq!(mca2.chunks[0].as_ref().unwrap().z, 0);
        assert_eq!(mca2.chunks[101].as_ref().unwrap().x, 5);
        assert_eq!(mca2.chunks[101].as_ref().unwrap().z, 3);
        assert_eq!(mca2.chunks[1023].as_ref().unwrap().x, 31);
        assert_eq!(mca2.chunks[1023].as_ref().unwrap().z, 31);

        // Verify no ghost chunks
        let count = mca2.chunks.iter().filter(|c| c.is_some()).count();
        assert_eq!(count, 3);
    }

    #[test]
    fn test_mca_negative_region_coords() {
        // Region (-1, -2): chunks should have absolute coords in [-32..-1] x [-64..-33]
        let mut chunks: Vec<Option<ChunkData>> = (0..1024).map(|_| None).collect();
        // local (0, 0) → absolute chunk (-32, -64)
        chunks[0] = Some(make_chunk(-32, -64));

        let mca = McaFile {
            chunks,
            region_x: -1,
            region_z: -2,
        };

        let bytes = mca.to_bytes().unwrap();
        let mca2 = McaFile::from_bytes(&bytes, -1, -2).unwrap();

        let chunk = mca2.chunks[0].as_ref().unwrap();
        assert_eq!(chunk.x, -32);
        assert_eq!(chunk.z, -64);
    }

    // ─── Chunk NBT fields per spec ──────────────────────────────────────────

    #[test]
    fn test_chunk_nbt_has_required_fields() {
        let chunk = make_chunk(5, 10);
        let nbt = build_chunk_nbt(&chunk);

        // Spec required fields
        assert_eq!(nbt.get::<_, i32>("DataVersion").unwrap(), 3700);
        assert_eq!(nbt.get::<_, i32>("xPos").unwrap(), 5);
        assert_eq!(nbt.get::<_, i32>("zPos").unwrap(), 10);
        assert_eq!(nbt.get::<_, i32>("yPos").unwrap(), -4);
        assert_eq!(nbt.get::<_, &str>("Status").unwrap(), "minecraft:full");
        assert!(nbt.get::<_, &NbtList>("sections").is_ok());
        assert!(nbt.get::<_, &NbtList>("block_entities").is_ok());
    }

    #[test]
    fn test_section_nbt_structure() {
        let section = ChunkSection {
            y: 4,
            palette: vec![
                BlockState::new("minecraft:air".to_string()),
                BlockState::new("minecraft:stone".to_string()),
            ],
            block_states: vec![0u16; 4096],
            biomes: None,
        };
        let nbt = build_section_nbt(&section, 4671);

        // Spec: Y byte, block_states compound, biomes compound
        assert_eq!(nbt.get::<_, i8>("Y").unwrap(), 4);

        let bs = nbt.get::<_, &NbtCompound>("block_states").unwrap();
        assert!(bs.get::<_, &NbtList>("palette").is_ok());
        assert!(bs.get::<_, &[i64]>("data").is_ok());

        let biomes = nbt.get::<_, &NbtCompound>("biomes").unwrap();
        assert!(biomes.get::<_, &NbtList>("palette").is_ok());
    }

    #[test]
    fn test_section_single_palette_omits_data() {
        // Spec: "single-block sections omit the data field"
        let section = ChunkSection {
            y: 0,
            palette: vec![BlockState::new("minecraft:air".to_string())],
            block_states: vec![0u16; 4096],
            biomes: None,
        };
        let nbt = build_section_nbt(&section, 4671);
        let bs = nbt.get::<_, &NbtCompound>("block_states").unwrap();
        assert!(
            bs.get::<_, &[i64]>("data").is_err(),
            "single-palette section should omit data"
        );
    }

    // ─── Block state palette in NBT ─────────────────────────────────────────

    #[test]
    fn test_palette_nbt_format() {
        let section = ChunkSection {
            y: 0,
            palette: vec![
                BlockState::new("minecraft:air".to_string()),
                BlockState::new("minecraft:oak_stairs".to_string())
                    .with_property("facing".to_string(), "north".to_string())
                    .with_property("half".to_string(), "bottom".to_string()),
            ],
            block_states: vec![0u16; 4096],
            biomes: None,
        };
        let nbt = build_section_nbt(&section, 4671);
        let bs = nbt.get::<_, &NbtCompound>("block_states").unwrap();
        let palette = bs.get::<_, &NbtList>("palette").unwrap();

        // First entry: just Name
        if let NbtTag::Compound(entry) = &palette[0] {
            assert_eq!(entry.get::<_, &str>("Name").unwrap(), "minecraft:air");
            assert!(entry.get::<_, &NbtCompound>("Properties").is_err());
        } else {
            panic!("palette entry should be Compound");
        }

        // Second entry: Name + Properties
        if let NbtTag::Compound(entry) = &palette[1] {
            assert_eq!(
                entry.get::<_, &str>("Name").unwrap(),
                "minecraft:oak_stairs"
            );
            let props = entry.get::<_, &NbtCompound>("Properties").unwrap();
            assert_eq!(props.get::<_, &str>("facing").unwrap(), "north");
            assert_eq!(props.get::<_, &str>("half").unwrap(), "bottom");
        } else {
            panic!("palette entry should be Compound");
        }
    }

    // ─── Block entity roundtrip ─────────────────────────────────────────────

    #[test]
    fn test_block_entity_roundtrip() {
        let mut be = BlockEntity::new("minecraft:chest".to_string(), (10, 64, 20));
        be.nbt_mut().insert(
            "CustomName".to_string(),
            crate::utils::NbtValue::String("Test Chest".to_string()),
        );

        let section = ChunkSection {
            y: 4,
            palette: vec![
                BlockState::new("minecraft:air".to_string()),
                BlockState::new("minecraft:chest".to_string()),
            ],
            block_states: {
                let mut bs = vec![0u16; 4096];
                bs[0] = 1;
                bs
            },
            biomes: None,
        };

        let chunk = ChunkData {
            x: 0,
            z: 1,
            data_version: 3700,
            status: "minecraft:full".to_string(),
            sections: vec![section],
            block_entities: vec![be],
            entities: Vec::new(),
            y_pos: -4,
        };

        let mut chunks: Vec<Option<ChunkData>> = (0..1024).map(|_| None).collect();
        // index = (0 & 31) + (1 & 31) * 32 = 32
        chunks[32] = Some(chunk);

        let mca = McaFile {
            chunks,
            region_x: 0,
            region_z: 0,
        };

        let bytes = mca.to_bytes().unwrap();
        let mca2 = McaFile::from_bytes(&bytes, 0, 0).unwrap();
        let chunk2 = mca2.chunks[32].as_ref().unwrap();

        assert_eq!(chunk2.block_entities.len(), 1);
        assert_eq!(chunk2.block_entities[0].id, "minecraft:chest");
        assert_eq!(chunk2.block_entities[0].position, (10, 64, 20));
    }

    // ─── Compression type ───────────────────────────────────────────────────

    #[test]
    fn test_compression_type_values() {
        // Spec: 1=Gzip, 2=Zlib, 3=Uncompressed, 4=LZ4
        assert_eq!(
            CompressionType::from_byte(1).unwrap(),
            CompressionType::Gzip
        );
        assert_eq!(
            CompressionType::from_byte(2).unwrap(),
            CompressionType::Zlib
        );
        assert_eq!(
            CompressionType::from_byte(3).unwrap(),
            CompressionType::Uncompressed
        );
        // LZ4 returns error (unsupported)
        assert!(CompressionType::from_byte(4).is_err());
        // Unknown type
        assert!(CompressionType::from_byte(5).is_err());
        assert!(CompressionType::from_byte(127).is_err());
    }

    // ─── Section Y ordering ─────────────────────────────────────────────────

    #[test]
    fn test_multiple_sections_y_ordering() {
        let sections = vec![
            make_section(-4, "minecraft:bedrock"),
            make_section(0, "minecraft:stone"),
            make_section(4, "minecraft:air"),
        ];

        let chunk = ChunkData {
            x: 0,
            z: 0,
            data_version: 3700,
            status: "minecraft:full".to_string(),
            sections,
            block_entities: Vec::new(),
            entities: Vec::new(),
            y_pos: -4,
        };

        let mut chunks: Vec<Option<ChunkData>> = (0..1024).map(|_| None).collect();
        chunks[0] = Some(chunk);

        let mca = McaFile {
            chunks,
            region_x: 0,
            region_z: 0,
        };

        let bytes = mca.to_bytes().unwrap();
        let mca2 = McaFile::from_bytes(&bytes, 0, 0).unwrap();
        let chunk2 = mca2.chunks[0].as_ref().unwrap();

        assert_eq!(chunk2.sections.len(), 3);
        // Verify section Y values preserved
        let ys: Vec<i8> = chunk2.sections.iter().map(|s| s.y).collect();
        assert!(ys.contains(&-4));
        assert!(ys.contains(&0));
        assert!(ys.contains(&4));
    }

    // ─── Full MCA roundtrip with all features ───────────────────────────────

    #[test]
    fn test_mca_roundtrip() {
        let mut section = ChunkSection {
            y: 0,
            palette: vec![
                BlockState::new("minecraft:air".to_string()),
                BlockState::new("minecraft:stone".to_string()),
            ],
            block_states: vec![0u16; 4096],
            biomes: None,
        };
        section.block_states[0] = 1;
        section.block_states[1] = 1;
        section.block_states[100] = 1;

        let chunk = ChunkData {
            x: 0,
            z: 0,
            data_version: 3700,
            status: "minecraft:full".to_string(),
            sections: vec![section],
            block_entities: Vec::new(),
            entities: Vec::new(),
            y_pos: -4,
        };

        let mut chunks: Vec<Option<ChunkData>> = (0..1024).map(|_| None).collect();
        chunks[0] = Some(chunk);

        let mca = McaFile {
            chunks,
            region_x: 0,
            region_z: 0,
        };

        let bytes = mca.to_bytes().unwrap();
        assert!(is_mca(&bytes));

        let mca2 = McaFile::from_bytes(&bytes, 0, 0).unwrap();
        let chunk2 = mca2.chunks[0].as_ref().unwrap();
        assert_eq!(chunk2.x, 0);
        assert_eq!(chunk2.z, 0);
        assert_eq!(chunk2.data_version, 3700);
        assert_eq!(chunk2.status, "minecraft:full");
        assert_eq!(chunk2.y_pos, -4);
        assert_eq!(chunk2.sections.len(), 1);
        assert_eq!(chunk2.sections[0].palette.len(), 2);
        assert_eq!(chunk2.sections[0].palette[0].name, "minecraft:air");
        assert_eq!(chunk2.sections[0].palette[1].name, "minecraft:stone");
        assert_eq!(chunk2.sections[0].block_states[0], 1);
        assert_eq!(chunk2.sections[0].block_states[1], 1);
        assert_eq!(chunk2.sections[0].block_states[100], 1);
        assert_eq!(chunk2.sections[0].block_states[2], 0);
    }

    #[test]
    fn test_mca_roundtrip_with_properties() {
        // Verify block properties survive roundtrip
        let section = ChunkSection {
            y: 0,
            palette: vec![
                BlockState::new("minecraft:air".to_string()),
                BlockState::new("minecraft:redstone_wire".to_string())
                    .with_property("power".to_string(), "15".to_string())
                    .with_property("east".to_string(), "side".to_string()),
                BlockState::new("minecraft:oak_stairs".to_string())
                    .with_property("facing".to_string(), "north".to_string())
                    .with_property("half".to_string(), "top".to_string())
                    .with_property("shape".to_string(), "straight".to_string()),
            ],
            block_states: {
                let mut bs = vec![0u16; 4096];
                bs[0] = 1;
                bs[1] = 2;
                bs
            },
            biomes: None,
        };

        let chunk = ChunkData {
            x: 0,
            z: 0,
            data_version: 3700,
            status: "minecraft:full".to_string(),
            sections: vec![section],
            block_entities: Vec::new(),
            entities: Vec::new(),
            y_pos: -4,
        };

        let mut chunks: Vec<Option<ChunkData>> = (0..1024).map(|_| None).collect();
        chunks[0] = Some(chunk);

        let mca = McaFile {
            chunks,
            region_x: 0,
            region_z: 0,
        };

        let bytes = mca.to_bytes().unwrap();
        let mca2 = McaFile::from_bytes(&bytes, 0, 0).unwrap();
        let chunk2 = mca2.chunks[0].as_ref().unwrap();

        let redstone = &chunk2.sections[0].palette[1];
        assert_eq!(redstone.name, "minecraft:redstone_wire");
        assert_eq!(redstone.get_property("power"), Some(&SmolStr::from("15")));
        assert_eq!(redstone.get_property("east"), Some(&SmolStr::from("side")));

        let stairs = &chunk2.sections[0].palette[2];
        assert_eq!(stairs.name, "minecraft:oak_stairs");
        assert_eq!(stairs.get_property("facing"), Some(&SmolStr::from("north")));
        assert_eq!(stairs.get_property("half"), Some(&SmolStr::from("top")));
    }

    // ─── Helpers ────────────────────────────────────────────────────────────

    fn make_chunk(x: i32, z: i32) -> ChunkData {
        ChunkData {
            x,
            z,
            data_version: 3700,
            status: "minecraft:full".to_string(),
            sections: vec![ChunkSection {
                y: 0,
                palette: vec![
                    BlockState::new("minecraft:air".to_string()),
                    BlockState::new("minecraft:stone".to_string()),
                ],
                block_states: {
                    let mut bs = vec![0u16; 4096];
                    bs[0] = 1;
                    bs
                },
                biomes: None,
            }],
            block_entities: Vec::new(),
            entities: Vec::new(),
            y_pos: -4,
        }
    }

    fn make_section(y: i8, block_name: &str) -> ChunkSection {
        ChunkSection {
            y,
            palette: vec![
                BlockState::new("minecraft:air".to_string()),
                BlockState::new(block_name.to_string()),
            ],
            block_states: {
                let mut bs = vec![0u16; 4096];
                bs[0] = 1;
                bs
            },
            biomes: None,
        }
    }

    fn make_single_chunk_mca(index: usize, region_x: i32, region_z: i32) -> McaFile {
        let chunk_x = region_x * 32 + (index % 32) as i32;
        let chunk_z = region_z * 32 + (index / 32) as i32;
        let mut chunks: Vec<Option<ChunkData>> = (0..1024).map(|_| None).collect();
        chunks[index] = Some(make_chunk(chunk_x, chunk_z));
        McaFile {
            chunks,
            region_x,
            region_z,
        }
    }
}
