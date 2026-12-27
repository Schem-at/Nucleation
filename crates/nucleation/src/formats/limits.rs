//! Allocation and decompression limits for untrusted schematic inputs.

use crate::formats::error::{FormatError, Result};
use crate::nbt::io::{
    read_nbt_header_with_limits, read_nbt_skip_large_byte_arrays, read_nbt_streaming_list,
    read_nbt_with_limits, ListStream,
    seek_nbt_byte_array_by_path, NbtReadLimits,
};
use crate::nbt::{Endian, NbtMap, NbtValue};
use crate::UniversalSchematic;
use flate2::read::GzDecoder;
use quartz_nbt::NbtCompound;
use serde::{Deserialize, Serialize};
use std::io::{BufReader, Error, ErrorKind, Read, Seek};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeLimits {
    pub max_input_bytes: usize,
    pub max_decompressed_bytes: usize,
    pub max_dimension: usize,
    pub max_volume: usize,
    pub max_regions: usize,
    pub max_palette_entries: usize,
    pub max_entities: usize,
    pub max_block_entities: usize,
    pub max_nbt_depth: usize,
    pub max_nbt_string_bytes: usize,
    pub max_nbt_collection_items: usize,
    pub max_nbt_nodes: usize,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 256 * 1024 * 1024,
            max_decompressed_bytes: 1024 * 1024 * 1024,
            max_dimension: 16_384,
            max_volume: 536_870_912,
            max_regions: 16_384,
            max_palette_entries: 1_048_576,
            max_entities: 1_000_000,
            max_block_entities: 16_000_000,
            max_nbt_depth: 64,
            max_nbt_string_bytes: 1024 * 1024,
            max_nbt_collection_items: 536_870_912,
            max_nbt_nodes: 64_000_000,
        }
    }
}

// Each rider is a separate simulation body. Decoding already limits NBT depth.
fn passenger_count(tag: Option<&crate::NbtValue>) -> usize {
    use crate::NbtValue as Value;
    let Some(Value::List(riders)) = tag else {
        return 0;
    };
    riders
        .iter()
        .fold(riders.len(), |total, rider| match rider {
            Value::Compound(fields) => {
                total.saturating_add(passenger_count(fields.get("Passengers")))
            }
            _ => total,
        })
}

impl DecodeLimits {
    pub fn validate(&self) -> Result<()> {
        if self.max_input_bytes == 0
            || self.max_decompressed_bytes == 0
            || self.max_dimension == 0
            || self.max_volume == 0
            || self.max_regions == 0
            || self.max_nbt_depth == 0
            || self.max_nbt_string_bytes == 0
            || self.max_nbt_collection_items == 0
            || self.max_nbt_nodes == 0
        {
            return Err(FormatError::Parse(
                "decode limits must be greater than zero".into(),
            ));
        }
        Ok(())
    }

    pub fn check_input(&self, data: &[u8]) -> Result<()> {
        self.validate()?;
        if data.len() > self.max_input_bytes {
            return Err(FormatError::Parse(format!(
                "input byte limit exceeded: {} > {}",
                data.len(),
                self.max_input_bytes
            )));
        }
        Ok(())
    }

    pub fn check_dimensions(&self, dimensions: (i64, i64, i64)) -> Result<usize> {
        let (x, y, z) = dimensions;
        if x <= 0 || y <= 0 || z <= 0 {
            return Err(FormatError::Parse("dimensions must be positive".into()));
        }
        let dims = [x, y, z].map(|value| {
            usize::try_from(value)
                .map_err(|_| FormatError::Parse("dimension is not addressable".into()))
        });
        let [x, y, z] = dims;
        let (x, y, z) = (x?, y?, z?);
        if x > self.max_dimension || y > self.max_dimension || z > self.max_dimension {
            return Err(FormatError::Parse("dimension limit exceeded".into()));
        }
        let volume = x
            .checked_mul(y)
            .and_then(|value| value.checked_mul(z))
            .ok_or_else(|| FormatError::Parse("volume overflow".into()))?;
        if volume > self.max_volume {
            return Err(FormatError::Parse("volume limit exceeded".into()));
        }
        Ok(volume)
    }

    /// Files one ZIP archive may list. Saves hold several small files per player
    /// and dimension next to each region, hence the margin over `max_regions`.
    pub fn max_archive_entries(&self) -> usize {
        self.max_regions.saturating_mul(16)
    }

    pub fn nbt(&self) -> NbtReadLimits {
        NbtReadLimits {
            max_depth: self.max_nbt_depth,
            max_string_bytes: self.max_nbt_string_bytes,
            max_collection_items: self.max_nbt_collection_items,
            max_nodes: self.max_nbt_nodes,
        }
    }

    pub fn validate_schematic(&self, schematic: &UniversalSchematic) -> Result<()> {
        let regions = 1usize.saturating_add(schematic.other_regions.len());
        if regions > self.max_regions {
            return Err(FormatError::Parse("region limit exceeded".into()));
        }
        let mut total_volume = 0usize;
        let mut entities = 0usize;
        let mut block_entities = 0usize;
        for region in
            std::iter::once(&schematic.default_region).chain(schematic.other_regions.values())
        {
            let volume = self.check_dimensions((
                i64::from(region.size.0),
                i64::from(region.size.1),
                i64::from(region.size.2),
            ))?;
            total_volume = total_volume
                .checked_add(volume)
                .ok_or_else(|| FormatError::Parse("total volume overflow".into()))?;
            if total_volume > self.max_volume {
                return Err(FormatError::Parse("total volume limit exceeded".into()));
            }
            if region.palette_len() > self.max_palette_entries {
                return Err(FormatError::Parse("palette limit exceeded".into()));
            }
            for entity in &region.entities {
                entities = entities.saturating_add(1);
                entities = entities.saturating_add(passenger_count(entity.nbt.get("Passengers")));
            }
            block_entities = block_entities.saturating_add(region.block_entities.len());
        }
        if entities > self.max_entities {
            return Err(FormatError::Parse("entity limit exceeded".into()));
        }
        if block_entities > self.max_block_entities {
            return Err(FormatError::Parse("block-entity limit exceeded".into()));
        }
        Ok(())
    }
}

pub(crate) struct BoundedReader<R> {
    inner: R,
    remaining: usize,
}

impl<R: Read> BoundedReader<R> {
    pub(crate) fn new(inner: R, max_bytes: usize) -> Self {
        Self {
            inner,
            remaining: max_bytes,
        }
    }
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let max_read = buf.len().min(self.remaining.saturating_add(1));
        let read = self.inner.read(&mut buf[..max_read])?;
        if read > self.remaining {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "decompressed byte limit exceeded",
            ));
        }
        self.remaining -= read;
        Ok(read)
    }
}

/// Open an untrusted ZIP archive, refusing one that lists too many files.
pub(crate) fn open_archive<R: Read + Seek>(
    reader: R,
    limits: &DecodeLimits,
) -> Result<zip::ZipArchive<R>> {
    let archive = zip::ZipArchive::new(reader)?;
    if archive.len() > limits.max_archive_entries() {
        return Err(FormatError::Parse(format!(
            "archive entry limit exceeded: {} > {}",
            archive.len(),
            limits.max_archive_entries()
        )));
    }
    Ok(archive)
}

/// Inflate entry `index`, taking its size out of `remaining`. Callers share one
/// `remaining` between entries: several can point at the same compressed bytes,
/// so a cap on each would not bound their sum.
pub(crate) fn read_archive_entry<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    index: usize,
    remaining: &mut usize,
) -> Result<Vec<u8>> {
    let entry = archive.by_index(index)?;
    // Refuse an honest bomb before inflating it. The declared size may lie, so
    // the reader below still counts.
    if entry.size() > *remaining as u64 {
        return Err(FormatError::Parse(format!(
            "decompressed byte limit exceeded: {} needs {} bytes, {remaining} left",
            entry.name(),
            entry.size()
        )));
    }
    let mut bytes = Vec::new();
    BoundedReader::new(entry, *remaining).read_to_end(&mut bytes)?;
    *remaining -= bytes.len();
    Ok(bytes)
}

pub(crate) fn parse_gzip_nbt(data: &[u8], limits: &DecodeLimits) -> Result<NbtCompound> {
    Ok(parse_gzip_nbt_map(data, limits)?.into_quartz_nbt())
}

/// [`parse_gzip_nbt`] without the conversion to quartz, for readers that
/// take parts of the raw tree by value. Streams directly through `GzDecoder`
/// so the decompressed NBT is never held twice in memory.
pub(crate) fn parse_gzip_nbt_map(data: &[u8], limits: &DecodeLimits) -> Result<NbtMap> {
    limits.check_input(data)?;
    let bounded = BoundedReader::new(GzDecoder::new(data), limits.max_decompressed_bytes);
    let mut reader = BufReader::with_capacity(64 * 1024, bounded);
    let root = read_nbt_with_limits(&mut reader, Endian::Big, limits.nbt())?;
    match root {
        NbtValue::Compound(value) => Ok(value),
        _ => Err(FormatError::Parse("root NBT is not a compound".into())),
    }
}

/// Streams a gzipped NBT file like [`parse_gzip_nbt_map`], skipping any
/// `ByteArray` larger than `max_inline_bytes` so huge block arrays can be
/// streamed directly into chunked storage without buffering `Vec<i8>`.
pub(crate) fn parse_gzip_nbt_map_skip_large_bytes(
    data: &[u8],
    limits: &DecodeLimits,
    max_inline_bytes: usize,
) -> Result<(NbtMap, bool)> {
    limits.check_input(data)?;
    let bounded = BoundedReader::new(GzDecoder::new(data), limits.max_decompressed_bytes);
    let mut reader = BufReader::with_capacity(64 * 1024, bounded);
    let (root, skipped) =
        read_nbt_skip_large_byte_arrays(&mut reader, Endian::Big, limits.nbt(), max_inline_bytes)?;
    match root {
        NbtValue::Compound(value) => Ok((value, skipped)),
        _ => Err(FormatError::Parse("root NBT is not a compound".into())),
    }
}

/// Open a buffered gzipped reader positioned at the first byte of a target
/// `ByteArray` in the NBT tree, returning `(reader, byte_len)`.
#[allow(clippy::type_complexity)]
pub(crate) fn open_gzip_nbt_byte_array<'a>(
    data: &'a [u8],
    limits: &DecodeLimits,
    targets: &[&[&str]],
) -> Result<(BufReader<BoundedReader<GzDecoder<&'a [u8]>>>, usize)> {
    limits.check_input(data)?;
    let bounded = BoundedReader::new(GzDecoder::new(data), limits.max_decompressed_bytes);
    let mut reader = BufReader::with_capacity(64 * 1024, bounded);
    let len = seek_nbt_byte_array_by_path(&mut reader, Endian::Big, limits.nbt(), targets)?;
    Ok((reader, len))
}

/// The root compound of big-endian NBT, gzipped or not, with the list at `path`
/// going to `take` instead: see [`read_nbt_streaming_list`].
pub(crate) fn parse_nbt_streaming_list(
    data: &[u8],
    limits: &DecodeLimits,
    path: &[&str],
    take: impl FnMut(ListStream<'_, BufReader<BoundedReader<Box<dyn Read + '_>>>>) -> std::io::Result<()>,
) -> Result<NbtMap> {
    limits.check_input(data)?;
    let raw: Box<dyn Read + '_> = if data.starts_with(&[0x1f, 0x8b]) {
        Box::new(GzDecoder::new(data))
    } else {
        Box::new(data)
    };
    let bounded = BoundedReader::new(raw, limits.max_decompressed_bytes);
    let mut reader = BufReader::with_capacity(64 * 1024, bounded);
    Ok(read_nbt_streaming_list(&mut reader, Endian::Big, limits.nbt(), path, take)?)
}

/// Streams a gzipped NBT file keeping only compound keys and scalar headers
/// up to `max_compound_depth`, skipping large array/list payloads in O(1) RAM.
pub(crate) fn parse_gzip_nbt_header(
    data: &[u8],
    limits: &DecodeLimits,
    max_compound_depth: usize,
) -> Result<NbtMap> {
    limits.check_input(data)?;
    read_header(GzDecoder::new(data), limits, max_compound_depth)
}

/// [`parse_gzip_nbt_header`] for uncompressed NBT.
pub(crate) fn parse_raw_nbt_header(
    data: &[u8],
    limits: &DecodeLimits,
    max_compound_depth: usize,
) -> Result<NbtMap> {
    limits.check_input(data)?;
    read_header(data, limits, max_compound_depth)
}

fn read_header(raw: impl Read, limits: &DecodeLimits, max_compound_depth: usize) -> Result<NbtMap> {
    let bounded = BoundedReader::new(raw, limits.max_decompressed_bytes);
    let mut reader = BufReader::with_capacity(64 * 1024, bounded);
    let root =
        read_nbt_header_with_limits(&mut reader, Endian::Big, limits.nbt(), max_compound_depth)?;
    match root {
        NbtValue::Compound(value) => Ok(value),
        _ => Err(FormatError::Parse("root NBT is not a compound".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::manager::get_manager;
    use crate::nbt::{NbtMap, NbtValue};
    use crate::BlockState;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn gzip_nbt(map: &NbtMap) -> Vec<u8> {
        let mut raw = Vec::new();
        crate::nbt::io::write_nbt(&mut raw, map, "", Endian::Big).unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&raw).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn gzip_and_string_limits_fail_before_unbounded_growth() {
        let mut root = NbtMap::new();
        root.insert("message".into(), NbtValue::String("hello".into()));
        let data = gzip_nbt(&root);

        let limits = DecodeLimits {
            max_decompressed_bytes: 8,
            ..Default::default()
        };
        assert!(parse_gzip_nbt(&data, &limits).is_err());

        let limits = DecodeLimits {
            max_decompressed_bytes: 1024,
            max_nbt_string_bytes: 4,
            ..Default::default()
        };
        assert!(parse_gzip_nbt(&data, &limits).is_err());
    }

    #[test]
    fn manager_rejects_volume_before_litematic_region_allocation() {
        let mut schematic = UniversalSchematic::new("bounded".into());
        schematic.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
        schematic.set_block(1, 0, 0, &BlockState::new("minecraft:stone"));
        let data = crate::formats::litematic::to_litematic(&schematic).unwrap();
        let limits = DecodeLimits {
            max_volume: 1,
            ..Default::default()
        };
        let manager = get_manager();
        assert!(manager
            .lock()
            .unwrap()
            .read_bounded(&data, &limits)
            .is_err());
    }

    #[test]
    fn dimensions_use_checked_arithmetic() {
        let limits = DecodeLimits::default();
        assert!(limits.check_dimensions((-1, 1, 1)).is_err());
        assert!(limits.check_dimensions((i64::MAX, 2, 2)).is_err());
    }
}
