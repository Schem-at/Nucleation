//! Legacy MCEdit / Classic Schematic (`.schematic`) format importer.
//!
//! This is the pre-Sponge schematic format used by MCEdit, WorldEdit (pre-1.13),
//! and countless community builds. It predates Minecraft's 1.13 "flattening" —
//! block identity is encoded as a numeric ID (0–4095) plus 4-bit metadata,
//! rather than a string blockstate. The format is deprecated; Nucleation
//! supports it for **import only** so old community files can be loaded and
//! re-exported to a modern format.
//!
//! ## Structure
//!
//! ```text
//! Schematic (compound)
//!   Width:      short    (X size)
//!   Height:     short    (Y size)
//!   Length:     short    (Z size)
//!   Materials:  string   ("Alpha" for Java Edition)
//!   Blocks:     byte[]   one numeric block ID per cell (lower 8 bits)
//!   AddBlocks:  byte[]   (optional) upper 4 bits of block ID, nibble-packed
//!   Data:       byte[]   one metadata byte per cell (only low nibble used)
//!   Entities:   list<compound>
//!   TileEntities: list<compound>
//!   WEOffsetX/Y/Z, WEOriginX/Y/Z: int (WorldEdit extensions)
//! ```
//!
//! Array order is `y * Width * Length + z * Width + x`.

use quartz_nbt::{NbtCompound, NbtList, NbtTag};

use crate::block_entity::BlockEntity;
use crate::block_state::BlockState;
use crate::entity::Entity;
use crate::formats::error::Result;
use crate::formats::manager::SchematicImporter;
use crate::region::Region;
use crate::universal_schematic::UniversalSchematic;

pub struct ClassicSchematicFormat;

impl SchematicImporter for ClassicSchematicFormat {
    fn name(&self) -> String {
        "classic_schematic".to_string()
    }

    fn detect(&self, data: &[u8]) -> bool {
        is_classic_schematic(data)
    }

    fn detect_bounded(&self, data: &[u8], limits: &crate::formats::limits::DecodeLimits) -> bool {
        from_classic_schematic_bounded(data, limits).is_ok()
    }

    fn read(&self, data: &[u8]) -> Result<UniversalSchematic> {
        from_classic_schematic(data)
    }

    fn read_bounded(
        &self,
        data: &[u8],
        limits: &crate::formats::limits::DecodeLimits,
    ) -> Result<UniversalSchematic> {
        from_classic_schematic_bounded(data, limits)
    }
}

/// Detect whether `data` is a legacy MCEdit `.schematic`. Returns `true` when
/// the file has a `Blocks` byte-array and a `Materials` string, and does NOT
/// have the Sponge-era `Version` or `DataVersion` fields.
pub fn is_classic_schematic(data: &[u8]) -> bool {
    let Ok(root) = decompress_and_parse(data) else {
        return false;
    };
    let has_blocks_bytearr = matches!(root.get::<_, &NbtTag>("Blocks"), Ok(NbtTag::ByteArray(_)));
    let has_materials = root.get::<_, &str>("Materials").is_ok();
    let no_sponge_version = root.get::<_, i32>("Version").is_err();
    let no_data_version = root.get::<_, i32>("DataVersion").is_err();
    has_blocks_bytearr && has_materials && no_sponge_version && no_data_version
}

fn decompress_and_parse(data: &[u8]) -> Result<NbtCompound> {
    crate::formats::limits::parse_gzip_nbt(data, &crate::formats::limits::DecodeLimits::default())
}

/// Read a legacy MCEdit `.schematic` into a `UniversalSchematic`.
pub fn from_classic_schematic(data: &[u8]) -> Result<UniversalSchematic> {
    from_classic_schematic_bounded(data, &crate::formats::limits::DecodeLimits::default())
}

pub fn from_classic_schematic_bounded(
    data: &[u8],
    limits: &crate::formats::limits::DecodeLimits,
) -> Result<UniversalSchematic> {
    let root = crate::formats::limits::parse_gzip_nbt(data, limits)?;

    let width = read_dimension(&root, "Width")?;
    let height = read_dimension(&root, "Height")?;
    let length = read_dimension(&root, "Length")?;
    if width <= 0 || height <= 0 || length <= 0 {
        return Err("Classic schematic has invalid dimensions".into());
    }
    let volume =
        limits.check_dimensions((i64::from(width), i64::from(height), i64::from(length)))?;

    let blocks = match root.get::<_, &NbtTag>("Blocks")? {
        NbtTag::ByteArray(v) => v.as_slice(),
        _ => return Err("Classic schematic 'Blocks' is not a byte array".into()),
    };
    let meta_arr = match root.get::<_, &NbtTag>("Data")? {
        NbtTag::ByteArray(v) => v.as_slice(),
        _ => return Err("Classic schematic 'Data' is not a byte array".into()),
    };
    let add_blocks = match root.get::<_, &NbtTag>("AddBlocks") {
        Ok(NbtTag::ByteArray(v)) => Some(v.as_slice()),
        _ => None,
    };

    if blocks.len() != volume || meta_arr.len() != volume {
        return Err("Blocks/Data length does not match Width*Height*Length".into());
    }

    let mut region = Region::new("Main".to_string(), (0, 0, 0), (width, height, length));

    let w = width as usize;
    let l = length as usize;
    for idx in 0..volume {
        let x = (idx % w) as i32;
        let z = ((idx / w) % l) as i32;
        let y = (idx / (w * l)) as i32;

        let base_id = blocks[idx] as u8 as u16;
        let high = add_blocks
            .and_then(|a| a.get(idx / 2).copied())
            .map(|byte| {
                let byte = byte as u8;
                if idx % 2 == 0 {
                    byte & 0x0F
                } else {
                    (byte >> 4) & 0x0F
                }
            })
            .unwrap_or(0);
        let id = base_id | ((high as u16) << 8);
        let meta = (meta_arr[idx] as u8) & 0x0F;

        if id == 0 {
            continue; // air — leave the cell at its default
        }

        let block = legacy_to_block_state(id, meta);
        region.set_block(x, y, z, &block);
    }

    // TileEntities: position + Id + opaque NBT payload. Positions in MCEdit are
    // absolute x/y/z relative to the schematic origin (0,0,0).
    if let Ok(list) = root.get::<_, &NbtList>("TileEntities") {
        for tag in list.iter() {
            if let NbtTag::Compound(be_nbt) = tag {
                if let Some(be) = parse_tile_entity(be_nbt) {
                    region.add_block_entity(be);
                }
            }
        }
    }

    // Entities: positions in `Pos` list of doubles.
    if let Ok(list) = root.get::<_, &NbtList>("Entities") {
        for tag in list.iter() {
            if let NbtTag::Compound(e_nbt) = tag {
                if let Ok(entity) = Entity::from_nbt(e_nbt) {
                    region.add_entity(entity);
                }
            }
        }
    }

    region.rescan_content();

    let name = root
        .get::<_, &str>("Name")
        .ok()
        .map(|s| s.to_string())
        .unwrap_or_else(|| "Classic Schematic".to_string());
    let mut schematic = UniversalSchematic::new(name);
    schematic.set_default_region(region);

    limits.validate_schematic(&schematic)?;
    Ok(schematic)
}

fn read_dimension(root: &NbtCompound, name: &str) -> Result<i32> {
    // MCEdit specifies Short dimensions, but some legacy schematic writers
    // emit Int instead. Accept either without narrowing; the caller validates
    // positivity, dimension limits and checked volume before allocating.
    match root.get::<_, &NbtTag>(name)? {
        NbtTag::Short(value) => Ok(i32::from(*value)),
        NbtTag::Int(value) => Ok(*value),
        _ => Err(format!("Classic schematic '{name}' must be a Short or Int").into()),
    }
}

fn parse_tile_entity(nbt: &NbtCompound) -> Option<BlockEntity> {
    let id = nbt.get::<_, &str>("id").ok()?.to_string();
    let x = nbt.get::<_, i32>("x").ok()?;
    let y = nbt.get::<_, i32>("y").ok()?;
    let z = nbt.get::<_, i32>("z").ok()?;

    // Translate the legacy schema (`id`+`x`+`y`+`z`) into the modern one
    // (`Id`+`Pos`) that BlockEntity::from_nbt expects, preserving the rest
    // of the payload untouched.
    let mut modern = nbt.clone();
    modern.insert("Id", NbtTag::String(normalize_tile_entity_id(&id)));
    modern.insert("Pos", NbtTag::IntArray(vec![x, y, z]));
    Some(BlockEntity::from_nbt(&modern))
}

/// MCEdit stored tile entity ids in TitleCase ("Chest", "Sign"). 1.13+ uses
/// "minecraft:chest". Normalise to the modern form where we can.
fn normalize_tile_entity_id(id: &str) -> String {
    if id.starts_with("minecraft:") {
        return id.to_string();
    }
    let mapped = match id {
        "Chest" => "minecraft:chest",
        "Trap" => "minecraft:trapped_chest",
        "Furnace" => "minecraft:furnace",
        "Dispenser" => "minecraft:dispenser",
        "Dropper" => "minecraft:dropper",
        "Hopper" => "minecraft:hopper",
        "MobSpawner" => "minecraft:mob_spawner",
        "Sign" => "minecraft:sign",
        "Skull" => "minecraft:skull",
        "Control" => "minecraft:command_block",
        "Beacon" => "minecraft:beacon",
        "EnderChest" => "minecraft:ender_chest",
        "EnchantTable" => "minecraft:enchanting_table",
        "Music" => "minecraft:noteblock",
        "RecordPlayer" => "minecraft:jukebox",
        "Piston" => "minecraft:piston",
        "Comparator" => "minecraft:comparator",
        "Cauldron" => "minecraft:brewing_stand",
        "Banner" => "minecraft:banner",
        other => {
            // Fall through: use a lowercased form under minecraft:
            return format!("minecraft:{}", other.to_lowercase());
        }
    };
    mapped.to_string()
}

// ─── legacy (id, meta) → BlockState ────────────────────────────────────────

/// Convert a legacy MC 1.12 `(id, meta)` pair to a modern `BlockState` via the
/// full Vanilla pre-1.13 flattening table (when `legacy-upgrade` is enabled) or
/// a minimal fallback otherwise. Unknown/modded ids fall back to
/// `minecraft:stone` so the geometry is preserved.
fn legacy_to_block_state(id: u16, meta: u8) -> BlockState {
    #[cfg(feature = "legacy-upgrade")]
    {
        if id < 256 {
            let index = ((id as i32) << 4) | i32::from(meta & 0x0F);
            if let Some((name, props)) =
                crate::dataconverter::flattening::get_flat_state_for_id(index)
            {
                let mut state = BlockState::new(name.to_string());
                for &(k, v) in props {
                    state = state.with_property(k, v);
                }
                return state;
            }
        }
        BlockState::new("minecraft:stone".to_string())
    }
    #[cfg(not(feature = "legacy-upgrade"))]
    {
        let simple = |name: &str| BlockState::new(format!("minecraft:{name}"));
        let horiz = |m: u8| match m & 0x03 {
            0 => "south",
            1 => "west",
            2 => "north",
            _ => "east",
        };
        let dir6 = |m: u8| match m & 0x07 {
            0 => "down",
            1 => "up",
            2 => "north",
            3 => "south",
            4 => "west",
            5 => "east",
            _ => "north",
        };
        match id {
            0 => simple("air"),
            1 => simple("stone"),
            33 => simple("piston")
                .with_property("facing", dir6(meta))
                .with_property("extended", if meta & 0x08 != 0 { "true" } else { "false" }),
            34 => simple("piston_head")
                .with_property("facing", dir6(meta))
                .with_property("type", if meta & 0x08 != 0 { "sticky" } else { "normal" })
                .with_property("short", "false"),
            29 => simple("sticky_piston")
                .with_property("facing", dir6(meta))
                .with_property("extended", if meta & 0x08 != 0 { "true" } else { "false" }),
            35 => {
                const COLORS: [&str; 16] = [
                    "white", "orange", "magenta", "light_blue", "yellow", "lime", "pink", "gray",
                    "light_gray", "cyan", "purple", "blue", "brown", "green", "red", "black",
                ];
                simple(&format!("{}_wool", COLORS[(meta & 0x0F) as usize]))
            }
            44 => {
                const SLABS: [&str; 8] = [
                    "smooth_stone", "sandstone", "oak", "cobblestone", "brick", "stone_brick",
                    "nether_brick", "quartz",
                ];
                simple(&format!("{}_slab", SLABS[(meta & 0x07) as usize]))
                    .with_property("type", if meta & 0x08 != 0 { "top" } else { "bottom" })
            }
            67 => {
                let facing = match meta & 0x03 {
                    0 => "east",
                    1 => "west",
                    2 => "south",
                    _ => "north",
                };
                simple("cobblestone_stairs")
                    .with_property("facing", facing)
                    .with_property("half", if meta & 0x04 != 0 { "top" } else { "bottom" })
            }
            69 => simple("lever"),
            93 | 94 => simple("repeater")
                .with_property("facing", horiz(meta))
                .with_property("delay", (((meta >> 2) & 0x03) + 1).to_string())
                .with_property("powered", if id == 94 { "true" } else { "false" }),
            149 | 150 => simple("comparator")
                .with_property("facing", horiz(meta))
                .with_property("mode", if meta & 0x04 != 0 { "subtract" } else { "compare" })
                .with_property("powered", if id == 150 || (meta & 0x08 != 0) { "true" } else { "false" }),
            152 => simple("redstone_block"),
            158 => simple("dropper").with_property("facing", dir6(meta)),
            218 => simple("observer")
                .with_property("facing", dir6(meta))
                .with_property("powered", if meta & 0x08 != 0 { "true" } else { "false" }),
            _ => simple("stone"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_classic(root: &NbtCompound) -> Vec<u8> {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use quartz_nbt::io::{write_nbt, Flavor};
        use std::io::Write;

        let mut raw = Vec::new();
        write_nbt(&mut raw, None, root, Flavor::Uncompressed).unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).unwrap();
        encoder.finish().unwrap()
    }

    fn integer_dimension_fixture() -> NbtCompound {
        let mut root = NbtCompound::new();
        root.insert("Width", NbtTag::Int(285));
        root.insert("Height", NbtTag::Int(1));
        root.insert("Length", NbtTag::Int(1));
        root.insert("Materials", NbtTag::String("Alpha".into()));
        let mut blocks = vec![0; 285];
        let mut data = vec![0; 285];
        blocks[284] = 34;
        data[284] = 11; // Sticky piston head facing south.
        root.insert("Blocks", NbtTag::ByteArray(blocks));
        root.insert("Data", NbtTag::ByteArray(data));
        root
    }

    #[test]
    fn classic_integer_dimensions_are_detected_and_read_without_narrowing() {
        let limits = crate::formats::limits::DecodeLimits::default();
        let manager = crate::formats::manager::get_manager();
        let mut root = integer_dimension_fixture();
        // Both the nonstandard Int dimensions used by old community files
        // and the specified Short form take the production bounded path.
        for short_dimensions in [false, true] {
            if short_dimensions {
                root.insert("Width", NbtTag::Short(285));
                root.insert("Height", NbtTag::Short(1));
                root.insert("Length", NbtTag::Short(1));
            }
            let bytes = encode_classic(&root);
            let (format, schematic) = manager
                .lock()
                .unwrap()
                .read_bounded_with_format(&bytes, &limits)
                .unwrap();
            assert_eq!(format, "classic_schematic");
            assert_eq!(schematic.get_dimensions(), (285, 1, 1));
            let head = schematic.get_block(284, 0, 0).unwrap();
            assert_eq!(head.name, "minecraft:piston_head");
            assert_eq!(head.get_property("facing").map(|s| s.as_str()), Some("south"));
            assert_eq!(head.get_property("type").map(|s| s.as_str()), Some("sticky"));
            assert_eq!(head.get_property("short").map(|s| s.as_str()), Some("false"));
        }
    }

    #[test]
    fn classic_integer_dimensions_still_validate_types_positivity_and_limits() {
        let default_limits = crate::formats::limits::DecodeLimits::default();
        for dimension in [
            NbtTag::Int(0),
            NbtTag::Int(-1),
            NbtTag::Int(i32::MAX),
            NbtTag::Long(285),
            NbtTag::String("285".into()),
        ] {
            let mut root = integer_dimension_fixture();
            root.insert("Width", dimension);
            assert!(from_classic_schematic_bounded(&encode_classic(&root), &default_limits).is_err());
        }

        let bytes = encode_classic(&integer_dimension_fixture());
        for limits in [
            crate::formats::limits::DecodeLimits {
                max_dimension: 284,
                ..default_limits.clone()
            },
            crate::formats::limits::DecodeLimits {
                max_volume: 284,
                ..default_limits
            },
        ] {
            let error = from_classic_schematic_bounded(&bytes, &limits)
                .expect_err("dimension and volume limits must still apply");
            assert!(error.to_string().contains("limit exceeded"));
        }
    }

    #[cfg(feature = "legacy-upgrade")]
    #[test]
    fn classic_piston_states_match_java_flattening_for_all_valid_metadata() {
        // Independent table extracted from Java's flattening converter, not
        // generated by the importer. Covers all 36 valid base/head states.
        for id in [29_u16, 33, 34] {
            for facing in 0..=5_u8 {
                for flag in [0, 8] {
                    let meta = facing | flag;
                    let expected = crate::dataconverter::flattening::get_nbt_for_id(
                        (i32::from(id) << 4) | i32::from(meta),
                    );
                    let mut expected = BlockState::from_nbt(&expected.to_quartz_nbt()).unwrap();
                    let mut actual = legacy_to_block_state(id, meta);
                    // Property insertion order is not part of a block state's
                    // meaning. Sorting retains every pair and duplicate while
                    // comparing the complete name, property set and values.
                    actual.properties.sort();
                    expected.properties.sort();
                    assert_eq!(actual, expected, "id={id}, meta={meta}");
                }
            }
        }
    }

    #[test]
    fn detects_sponge_as_not_classic() {
        // A gzipped, empty Sponge-style compound with Version=3 should NOT be
        // detected as classic. We can build one quickly:
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use quartz_nbt::io::{write_nbt, Flavor};
        use std::io::Write;

        let mut root = NbtCompound::new();
        root.insert("Version", NbtTag::Int(3));
        root.insert("Materials", NbtTag::String("Alpha".to_string()));
        let mut raw = Vec::new();
        write_nbt(&mut raw, None, &root, Flavor::Uncompressed).unwrap();
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&raw).unwrap();
        let gz = enc.finish().unwrap();
        assert!(!is_classic_schematic(&gz));
    }

    #[test]
    fn legacy_mapping_stone() {
        let bs = legacy_to_block_state(1, 0);
        assert_eq!(bs.name, "minecraft:stone");
    }

    #[test]
    fn legacy_mapping_cobblestone_stairs() {
        let bs = legacy_to_block_state(67, 4);
        assert_eq!(bs.name, "minecraft:cobblestone_stairs");
        assert_eq!(bs.get_property("facing").map(|s| s.as_str()), Some("east"));
        assert_eq!(bs.get_property("half").map(|s| s.as_str()), Some("top"));
    }

    #[test]
    fn legacy_mapping_stone_slab_top() {
        let bs = legacy_to_block_state(44, 11);
        assert_eq!(bs.name, "minecraft:cobblestone_slab");
        assert_eq!(bs.get_property("type").map(|s| s.as_str()), Some("top"));
    }

    #[test]
    fn legacy_mapping_wool_red() {
        let bs = legacy_to_block_state(35, 14);
        assert_eq!(bs.name, "minecraft:red_wool");
    }

    /// Regression for Schem-at/Nucleation#83: MCEdit .schematic import must map
    /// repeaters, comparators, observers, droppers, pistons, levers, and redstone blocks
    /// via the full pre-1.13 flattening table instead of turning them into stone.
    #[test]
    fn mcedit_redstone_blocks_do_not_become_stone() {
        let ids: Vec<i8> = [93u8, 149, 218, 158, 33, 69, 152]
            .into_iter()
            .map(|b| b as i8)
            .collect();
        let data: Vec<i8> = [1i8, 1, 2, 3, 5, 1, 0].to_vec();

        let mut root = NbtCompound::new();
        root.insert("Width", NbtTag::Short(ids.len() as i16));
        root.insert("Height", NbtTag::Short(1));
        root.insert("Length", NbtTag::Short(1));
        root.insert("Materials", NbtTag::String("Alpha".to_string()));
        root.insert("Blocks", NbtTag::ByteArray(ids));
        root.insert("Data", NbtTag::ByteArray(data));
        root.insert("Entities", NbtTag::List(quartz_nbt::NbtList::new()));
        root.insert("TileEntities", NbtTag::List(quartz_nbt::NbtList::new()));

        let bytes = encode_classic(&root);
        let schem = ClassicSchematicFormat.read(&bytes).expect("classic schematic reads");

        let names: Vec<String> = (0..7)
            .map(|x| {
                schem
                    .get_block(x, 0, 0)
                    .expect("block present")
                    .name
                    .to_string()
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "minecraft:repeater",
                "minecraft:comparator",
                "minecraft:observer",
                "minecraft:dropper",
                "minecraft:piston",
                "minecraft:lever",
                "minecraft:redstone_block",
            ]
        );
    }
}
