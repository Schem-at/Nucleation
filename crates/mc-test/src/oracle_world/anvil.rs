//! The smallest Anvil reader and writer an oracle world needs.
//!
//! nucleation has a full one, but it depends on this crate for its own tests,
//! and mc-tick's edit loop builds this crate: neither can afford the edge. This
//! one reads block states, block entities and entities out of any 1.18+ save —
//! including the layouts and key spellings later versions moved to — and writes
//! exactly the chunk shape the generator produces.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use quartz_nbt::io::{read_nbt, write_nbt, Flavor};
use quartz_nbt::{NbtCompound, NbtList, NbtTag};

use super::state::render_state;

const SECTOR: usize = 4096;

/// Where a save keeps its overworld, newest layout first. 26.x moved every
/// dimension under `dimensions/<namespace>/<path>/`.
const OVERWORLD_DIRS: [&str; 2] = ["dimensions/minecraft/overworld", "."];

/// One loaded chunk.
#[derive(Debug, Clone, Default)]
pub struct Chunk {
    /// The version that last wrote this chunk.
    pub data_version: i32,
    /// Section y → (palette, 4096 palette indices in y,z,x order).
    pub sections: BTreeMap<i32, (Vec<String>, Vec<u16>)>,
    /// Absolute position → block entity NBT, verbatim.
    pub block_entities: BTreeMap<[i32; 3], NbtCompound>,
    /// Entity NBT, verbatim, from the `entities/` region files.
    pub entities: Vec<NbtCompound>,
}

/// An Anvil save's overworld, fully in memory.
#[derive(Debug, Clone, Default)]
pub struct AnvilWorld {
    /// Chunk coordinates → chunk.
    pub chunks: BTreeMap<(i32, i32), Chunk>,
}

impl AnvilWorld {
    /// Read the overworld of the save at `dir`.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let root = OVERWORLD_DIRS
            .iter()
            .map(|sub| dir.join(sub))
            .find(|root| !region_files(&root.join("region")).is_empty())
            .ok_or_else(|| {
                format!(
                    "{}: no region files under region/ or dimensions/minecraft/overworld/region/ \
                     — not an Anvil world",
                    dir.display()
                )
            })?;
        let mut world = Self::default();
        for path in region_files(&root.join("region")) {
            for (pos, nbt) in read_region(&path)? {
                let chunk = parse_chunk(&nbt)
                    .map_err(|e| format!("{} chunk {pos:?}: {e}", path.display()))?;
                world.chunks.insert(pos, chunk);
            }
        }
        for path in region_files(&root.join("entities")) {
            for (pos, nbt) in read_region(&path)? {
                if let Some(chunk) = world.chunks.get_mut(&pos) {
                    chunk.entities = compounds(&nbt, "Entities");
                }
            }
        }
        Ok(world)
    }

    /// The block state at an absolute position; air where nothing is stored.
    pub fn block(&self, [x, y, z]: [i32; 3]) -> &str {
        self.chunks
            .get(&(x >> 4, z >> 4))
            .and_then(|chunk| chunk.sections.get(&(y >> 4)))
            .and_then(|(palette, cells)| palette.get(cells[cell_index(x, y, z)] as usize))
            .map_or("minecraft:air", String::as_str)
    }

    /// The block entity at an absolute position.
    pub fn block_entity(&self, pos: [i32; 3]) -> Option<&NbtCompound> {
        self.chunks
            .get(&(pos[0] >> 4, pos[2] >> 4))?
            .block_entities
            .get(&pos)
    }

    /// Every block entity, in position order within each chunk.
    pub fn block_entities(&self) -> impl Iterator<Item = ([i32; 3], &NbtCompound)> {
        self.chunks
            .values()
            .flat_map(|chunk| chunk.block_entities.iter().map(|(pos, nbt)| (*pos, nbt)))
    }

    /// The version the save was last written by: the newest chunk's.
    pub fn data_version(&self) -> i32 {
        self.chunks
            .values()
            .map(|c| c.data_version)
            .max()
            .unwrap_or(0)
    }

    /// Write one state, creating the chunk and section as needed.
    pub fn set_block(&mut self, [x, y, z]: [i32; 3], state: &str) {
        let (palette, cells) = self
            .chunks
            .entry((x >> 4, z >> 4))
            .or_default()
            .sections
            .entry(y >> 4)
            .or_insert_with(|| (vec!["minecraft:air".to_string()], vec![0; 4096]));
        let index = palette.iter().position(|s| s == state).unwrap_or_else(|| {
            palette.push(state.to_string());
            palette.len() - 1
        });
        cells[cell_index(x, y, z)] = index as u16;
    }

    /// Attach a block entity; `x`/`y`/`z` are written into the NBT for you.
    pub fn set_block_entity(&mut self, pos: [i32; 3], mut nbt: NbtCompound) {
        for (key, value) in ["x", "y", "z"].into_iter().zip(pos) {
            nbt.insert(key, value);
        }
        self.chunks
            .entry((pos[0] >> 4, pos[2] >> 4))
            .or_default()
            .block_entities
            .insert(pos, nbt);
    }

    /// Write `region/*.mca` and, when any chunk holds one, `entities/*.mca`.
    ///
    /// The bytes are a pure function of the contents: palettes are renumbered
    /// in first-use order, timestamps are zero.
    pub fn save(&self, dir: &Path, data_version: i32) -> Result<(), String> {
        let mut blocks: HashMap<(i32, i32), BTreeMap<usize, NbtCompound>> = HashMap::new();
        let mut entities = blocks.clone();
        for (&(cx, cz), chunk) in &self.chunks {
            let region = (cx >> 5, cz >> 5);
            let slot = ((cz & 31) * 32 + (cx & 31)) as usize;
            blocks
                .entry(region)
                .or_default()
                .insert(slot, build_chunk(cx, cz, chunk, data_version));
            if !chunk.entities.is_empty() {
                let mut nbt = NbtCompound::new();
                nbt.insert("DataVersion", data_version);
                nbt.insert("Position", NbtTag::IntArray(vec![cx, cz]));
                nbt.insert("Entities", list(chunk.entities.iter().cloned()));
                entities.entry(region).or_default().insert(slot, nbt);
            }
        }
        for (kind, regions) in [("region", blocks), ("entities", entities)] {
            for ((rx, rz), chunks) in regions {
                let path = dir.join(kind).join(format!("r.{rx}.{rz}.mca"));
                write_file(&path, &region_bytes(&chunks)?)?;
            }
        }
        Ok(())
    }
}

fn cell_index(x: i32, y: i32, z: i32) -> usize {
    (((y & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize
}

/// Write `bytes`, creating parent directories.
pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    std::fs::write(path, bytes).map_err(fail)
}

/// Gzipped NBT, the encoding of `level.dat` and structure templates.
pub(crate) fn gzip_nbt(nbt: &NbtCompound) -> Result<Vec<u8>, String> {
    let mut out = GzEncoder::new(Vec::new(), Compression::best());
    write_nbt(&mut out, None, nbt, Flavor::Uncompressed).map_err(|e| e.to_string())?;
    out.finish().map_err(|e| e.to_string())
}

/// An NBT list of compounds.
pub(crate) fn list(items: impl IntoIterator<Item = NbtCompound>) -> NbtList {
    let mut out = NbtList::new();
    for item in items {
        out.push(item);
    }
    out
}

/// The compounds of the list at `key`; empty when absent.
pub(crate) fn compounds(nbt: &NbtCompound, key: &str) -> Vec<NbtCompound> {
    match nbt.inner().get(key) {
        Some(NbtTag::List(items)) => items
            .iter()
            .filter_map(|tag| match tag {
                NbtTag::Compound(c) => Some(c.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// An integer of any NBT width.
pub(crate) fn int(nbt: &NbtCompound, key: &str) -> Option<i64> {
    match nbt.inner().get(key)? {
        NbtTag::Byte(v) => Some(i64::from(*v)),
        NbtTag::Short(v) => Some(i64::from(*v)),
        NbtTag::Int(v) => Some(i64::from(*v)),
        NbtTag::Long(v) => Some(*v),
        _ => None,
    }
}

/// The first of `keys` holding a string.
pub(crate) fn string<'a>(nbt: &'a NbtCompound, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| match nbt.inner().get(*key) {
        Some(NbtTag::String(s)) => Some(s.as_str()),
        _ => None,
    })
}

/// The first of `keys` holding a compound.
pub(crate) fn compound<'a>(nbt: &'a NbtCompound, keys: &[&str]) -> Option<&'a NbtCompound> {
    keys.iter().find_map(|key| match nbt.inner().get(*key) {
        Some(NbtTag::Compound(c)) => Some(c),
        _ => None,
    })
}

fn region_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "mca"))
        .filter(|path| path.metadata().is_ok_and(|m| m.len() > 0))
        .collect();
    files.sort();
    files
}

type Placed = ((i32, i32), NbtCompound);

fn read_region(path: &Path) -> Result<Vec<Placed>, String> {
    let fail = |what: String| format!("{}: {what}", path.display());
    let bytes = std::fs::read(path).map_err(|e| fail(e.to_string()))?;
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let coords: Vec<i32> = name
        .split('.')
        .skip(1)
        .filter_map(|n| n.parse().ok())
        .collect();
    let [rx, rz] = coords[..] else {
        return Err(fail("expected a name like r.<x>.<z>.mca".into()));
    };
    if bytes.len() < 2 * SECTOR {
        return Err(fail("truncated header".into()));
    }
    let mut out = Vec::new();
    for slot in 0..1024usize {
        let entry = &bytes[slot * 4..slot * 4 + 4];
        let offset = u32::from_be_bytes([0, entry[0], entry[1], entry[2]]) as usize * SECTOR;
        if offset == 0 {
            continue;
        }
        let pos = (rx * 32 + (slot % 32) as i32, rz * 32 + (slot / 32) as i32);
        let header = bytes
            .get(offset..offset + 5)
            .ok_or_else(|| fail(format!("chunk {pos:?} points past the end")))?;
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let external;
        // The high bit says the payload outgrew the region and sits beside it.
        let payload: &[u8] = if header[4] & 0x80 != 0 {
            let side = path.with_file_name(format!("c.{}.{}.mcc", pos.0, pos.1));
            external = std::fs::read(&side).map_err(|e| format!("{}: {e}", side.display()))?;
            &external
        } else {
            bytes
                .get(offset + 5..offset + 4 + length)
                .ok_or_else(|| fail(format!("chunk {pos:?} is truncated")))?
        };
        let mut raw = Vec::new();
        let read = match header[4] & 0x7f {
            1 => GzDecoder::new(payload).read_to_end(&mut raw),
            2 => ZlibDecoder::new(payload).read_to_end(&mut raw),
            3 => {
                raw.extend_from_slice(payload);
                Ok(raw.len())
            }
            other => {
                return Err(fail(format!(
                    "chunk {pos:?} uses compression {other}; re-save it with \
                     region-file-compression=deflate"
                )))
            }
        };
        read.map_err(|e| fail(format!("chunk {pos:?}: {e}")))?;
        let (nbt, _) = read_nbt(&mut raw.as_slice(), Flavor::Uncompressed)
            .map_err(|e| fail(format!("chunk {pos:?}: {e}")))?;
        out.push((pos, nbt));
    }
    Ok(out)
}

fn parse_chunk(nbt: &NbtCompound) -> Result<Chunk, String> {
    let mut chunk = Chunk {
        data_version: int(nbt, "DataVersion").unwrap_or(0) as i32,
        ..Chunk::default()
    };
    for section in compounds(nbt, "sections") {
        let y = int(&section, "Y").ok_or("a section has no Y")? as i32;
        let Some(states) = compound(&section, &["block_states"]) else {
            continue; // light-only sections carry no blocks
        };
        let palette: Vec<String> = match states.inner().get("palette") {
            Some(NbtTag::List(entries)) => entries
                .iter()
                .map(palette_entry)
                .collect::<Result<_, _>>()?,
            _ => return Err(format!("section {y} has no palette")),
        };
        if palette.iter().all(|state| state == "minecraft:air") {
            continue;
        }
        let cells = match states.inner().get("data") {
            Some(NbtTag::LongArray(packed)) => unpack(packed, palette.len()),
            _ => vec![0; 4096],
        };
        if cells.len() != 4096 || cells.iter().any(|&c| c as usize >= palette.len()) {
            return Err(format!("section {y} has malformed block data"));
        }
        chunk.sections.insert(y, (palette, cells));
    }
    for entity in compounds(nbt, "block_entities") {
        let at = |key| int(&entity, key).map(|v| v as i32);
        if let (Some(x), Some(y), Some(z)) = (at("x"), at("y"), at("z")) {
            chunk.block_entities.insert([x, y, z], entity);
        }
    }
    Ok(chunk)
}

/// `{Name, Properties}` up to 26.3, `{id, properties}` from DataVersion 5006.
fn palette_entry(tag: &NbtTag) -> Result<String, String> {
    let entry = match tag {
        NbtTag::Compound(c) => c,
        NbtTag::String(name) => return Ok(name.clone()),
        other => return Err(format!("unreadable palette entry {other}")),
    };
    let name = string(entry, &["Name", "id"]).ok_or("a palette entry has no name")?;
    let props = compound(entry, &["Properties", "properties"]);
    let props = props.map(|p| {
        p.inner().iter().map(|(key, value)| {
            let value = match value {
                NbtTag::String(s) => s.clone(),
                other => other.to_snbt(),
            };
            (key.clone(), value)
        })
    });
    Ok(render_state(name, props.into_iter().flatten()))
}

/// Bits per block: at least 4, no index spanning two longs (1.16+).
fn bits_for(palette: usize) -> usize {
    (usize::BITS - palette.saturating_sub(1).leading_zeros()).max(4) as usize
}

fn unpack(packed: &[i64], palette: usize) -> Vec<u16> {
    let bits = bits_for(palette);
    let mask = (1u64 << bits) - 1;
    packed
        .iter()
        .flat_map(|&long| (0..64 / bits).map(move |i| ((long as u64 >> (i * bits)) & mask) as u16))
        .take(4096)
        .collect()
}

fn pack(cells: &[u16], bits: usize) -> Vec<i64> {
    cells
        .chunks(64 / bits)
        .map(|group| {
            group.iter().enumerate().fold(0u64, |long, (i, &cell)| {
                long | (u64::from(cell) << (i * bits))
            }) as i64
        })
        .collect()
}

fn build_chunk(cx: i32, cz: i32, chunk: &Chunk, data_version: i32) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.insert("DataVersion", data_version);
    nbt.insert("xPos", cx);
    nbt.insert("yPos", -4i32);
    nbt.insert("zPos", cz);
    nbt.insert("Status", "minecraft:full");
    nbt.insert("LastUpdate", 0i64);
    nbt.insert("InhabitedTime", 0i64);
    // Light is derived data; vanilla computes it on load.
    nbt.insert("isLightOn", 0i8);
    let sections = chunk.sections.iter().map(|(&y, (palette, cells))| {
        // Renumber so an overwritten state does not linger in the palette.
        let mut used: Vec<u16> = Vec::new();
        let compact: Vec<u16> = cells
            .iter()
            .map(|cell| {
                used.iter().position(|u| u == cell).unwrap_or_else(|| {
                    used.push(*cell);
                    used.len() - 1
                }) as u16
            })
            .collect();
        let mut states = NbtCompound::new();
        states.insert(
            "palette",
            list(used.iter().map(|&i| state_nbt(&palette[i as usize]))),
        );
        if used.len() > 1 {
            states.insert(
                "data",
                NbtTag::LongArray(pack(&compact, bits_for(used.len()))),
            );
        }
        let mut biomes = NbtCompound::new();
        let mut names = NbtList::new();
        names.push("minecraft:the_void");
        biomes.insert("palette", names);
        let mut section = NbtCompound::new();
        section.insert("Y", y as i8);
        section.insert("block_states", states);
        section.insert("biomes", biomes);
        section
    });
    nbt.insert("sections", list(sections.collect::<Vec<_>>()));
    nbt.insert(
        "block_entities",
        list(chunk.block_entities.values().cloned()),
    );
    nbt
}

/// A block state descriptor as `{Name, Properties}`.
pub(crate) fn state_nbt(state: &str) -> NbtCompound {
    let (name, props) = super::state::split_state(state);
    let mut nbt = NbtCompound::new();
    nbt.insert("Name", name);
    if !props.is_empty() {
        let mut properties = NbtCompound::new();
        for (key, value) in props {
            properties.insert(key, value);
        }
        nbt.insert("Properties", properties);
    }
    nbt
}

fn region_bytes(chunks: &BTreeMap<usize, NbtCompound>) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; 2 * SECTOR];
    for (&slot, nbt) in chunks {
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::best());
        let mut raw = Vec::new();
        write_nbt(&mut raw, None, nbt, Flavor::Uncompressed).map_err(|e| e.to_string())?;
        zlib.write_all(&raw).map_err(|e| e.to_string())?;
        let payload = zlib.finish().map_err(|e| e.to_string())?;

        let sector = out.len() / SECTOR;
        let count = (payload.len() + 5).div_ceil(SECTOR);
        if count > 255 {
            return Err(format!("chunk in slot {slot} is over 1 MiB compressed"));
        }
        out[slot * 4..slot * 4 + 4].copy_from_slice(&((sector << 8 | count) as u32).to_be_bytes());
        out.extend_from_slice(&(payload.len() as u32 + 1).to_be_bytes());
        out.push(2);
        out.extend_from_slice(&payload);
        out.resize((sector + count) * SECTOR, 0);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_world_reads_back_identically() {
        let dir = std::env::temp_dir().join(format!("oracle-anvil-{}", std::process::id()));
        let mut world = AnvilWorld::default();
        // Negative coordinates, two regions, and enough states for 5-bit cells.
        for x in -20..20 {
            let state = format!("minecraft:repeater[delay={},facing=north]", x + 21);
            world.set_block([x, 70, -3], &state);
        }
        let mut chest = NbtCompound::new();
        chest.insert("id", "minecraft:chest");
        world.set_block_entity([-1, 70, -3], chest);
        world.save(&dir, 4671).expect("saves");

        let back = AnvilWorld::open(&dir).expect("opens");
        std::fs::remove_dir_all(&dir).expect("cleans up");
        assert_eq!(back.data_version(), 4671);
        for x in -20..20 {
            let state = format!("minecraft:repeater[delay={},facing=north]", x + 21);
            assert_eq!(back.block([x, 70, -3]), state);
        }
        assert_eq!(back.block([0, 71, 0]), "minecraft:air");
        let chest = back.block_entity([-1, 70, -3]).expect("the chest survived");
        assert_eq!(string(chest, &["id"]), Some("minecraft:chest"));
    }

    #[test]
    fn both_palette_spellings_read_the_same() {
        let old = quartz_nbt::snbt::parse(
            r#"{Name:"minecraft:lever",Properties:{powered:"true",face:"floor"}}"#,
        );
        let new = quartz_nbt::snbt::parse(
            r#"{id:"minecraft:lever",properties:{powered:"true",face:"floor"}}"#,
        );
        for nbt in [old, new] {
            assert_eq!(
                palette_entry(&NbtTag::Compound(nbt.expect("parses"))).expect("reads"),
                "minecraft:lever[face=floor,powered=true]"
            );
        }
    }
}
