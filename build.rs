//! Generates the vendored blockpedia block tables (see `src/blockpedia/`).
//!
//! Reads the gzipped data snapshots in `data/blockpedia/` (Java 26.2 block
//! states in the PrismarineJS schema, generated from Mojang's data-generator
//! reports; official block semantics — kind/base/tags/full-cube; Bedrock
//! block states; Geyser blockstate mappings; and the texture-derived color
//! cache) and writes two files into `OUT_DIR`:
//!
//!   - `block_table.rs`     — `BLOCKS` PHF map of `BlockFacts` + color query helpers
//!   - `bedrock_mappings.rs` — Java<->Bedrock blockstate string PHF maps
//!
//! This is the prebuilt-data path only: no network access, ever. Refreshing
//! the snapshots is done by the `mc-data-refresh` tools (`tools/mc-data/`),
//! which rewrite the `.json.gz` files; a normal build then picks them up.
//!
//! Ported from the standalone blockpedia crate's build.rs, minus its
//! network/build-data/texture-extraction paths (the committed color cache is
//! the product of the full texture pipeline and is always preferred).

use anyhow::{Context, Result};
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::io::{Read, Write};
use std::path::Path;

/// Unified block data structure (same shape the blockpedia build used).
#[derive(Debug, Clone)]
struct UnifiedBlockData {
    id: String,
    properties: HashMap<String, Vec<String>>,
    default_state: HashMap<String, String>,
    transparent: bool,
    emit_light: u8,
    kind: String,
    base_block: Option<String>,
    tags: Vec<String>,
    full_cube: bool,
    has_block_entity: bool,
    bedrock_id: Option<String>,
    bedrock_properties: Option<HashMap<String, Vec<String>>>,
    bedrock_default_state: Option<HashMap<String, String>>,
}

/// Official block semantics parsed from `block_semantics.json.gz`
/// (kind / base block / tags / full-cube geometry / block entity;
/// see tools/mc-data/).
struct BlockSemantics {
    kind: String,
    base_block: Option<String>,
    tags: Vec<String>,
    full_cube: bool,
    block_entity: bool,
}

/// Parse `block_semantics.json.gz`: `id -> {kind, base?, tags[], full_cube}`.
fn parse_semantics(json_data: &str) -> Result<HashMap<String, BlockSemantics>> {
    let parsed: Value =
        serde_json::from_str(json_data).context("Failed to parse block semantics JSON")?;
    let map = parsed
        .as_object()
        .context("Block semantics JSON is not an object")?;
    let mut out = HashMap::new();
    for (id, entry) in map {
        out.insert(
            id.clone(),
            BlockSemantics {
                kind: entry["kind"]
                    .as_str()
                    .unwrap_or("minecraft:block")
                    .to_string(),
                base_block: entry["base"].as_str().map(String::from),
                tags: entry["tags"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                full_cube: entry["full_cube"].as_bool().unwrap_or(false),
                block_entity: entry["block_entity"].as_bool().unwrap_or(false),
            },
        );
    }
    Ok(out)
}

/// Attach the official semantics to the Java block list.
fn merge_semantics(
    java_blocks: &mut [UnifiedBlockData],
    semantics: &HashMap<String, BlockSemantics>,
) {
    let mut missing = 0usize;
    for block in java_blocks {
        match semantics.get(&block.id) {
            Some(s) => {
                block.kind = s.kind.clone();
                block.base_block = s.base_block.clone();
                block.tags = s.tags.clone();
                block.full_cube = s.full_cube;
                block.has_block_entity = s.block_entity;
            }
            None => missing += 1,
        }
    }
    if missing > 0 {
        println!(
            "cargo:warning=blockpedia data: {missing} blocks missing from block_semantics.json.gz"
        );
    }
}

fn read_gz(path: &Path) -> Result<String> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("Failed to open data file {}", path.display()))?;
    let mut decoder = flate2::read::GzDecoder::new(file);
    let mut out = String::new();
    decoder
        .read_to_string(&mut out)
        .with_context(|| format!("Failed to gunzip {}", path.display()))?;
    Ok(out)
}

/// Parse PrismarineJS pc blocks.json (array of block objects).
fn parse_prismarine(json_data: &str) -> Result<Vec<UnifiedBlockData>> {
    let parsed: Value =
        serde_json::from_str(json_data).context("Failed to parse PrismarineJS JSON")?;
    let blocks_array = parsed
        .as_array()
        .context("PrismarineJS JSON is not an array")?;

    let mut unified_blocks = Vec::new();
    for block in blocks_array {
        let block_obj = block.as_object().context("Block is not an object")?;
        let name = block_obj
            .get("name")
            .and_then(|n| n.as_str())
            .context("Block missing name field")?;
        let id = format!("minecraft:{name}");

        let mut properties = HashMap::new();
        if let Some(states) = block_obj.get("states").and_then(|s| s.as_array()) {
            for state in states {
                if let Some(state_obj) = state.as_object() {
                    if let (Some(prop_name), Some(prop_type), Some(num_values)) = (
                        state_obj.get("name").and_then(|n| n.as_str()),
                        state_obj.get("type").and_then(|t| t.as_str()),
                        state_obj.get("num_values").and_then(|n| n.as_u64()),
                    ) {
                        let values = match prop_type {
                            "bool" => vec!["false".to_string(), "true".to_string()],
                            "int" | "enum" => {
                                if let Some(values_array) =
                                    state_obj.get("values").and_then(|v| v.as_array())
                                {
                                    values_array
                                        .iter()
                                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                                        .collect()
                                } else if prop_type == "int" {
                                    (0..num_values).map(|i| i.to_string()).collect()
                                } else {
                                    (0..num_values).map(|i| format!("value_{i}")).collect()
                                }
                            }
                            _ => vec!["unknown".to_string()],
                        };
                        properties.insert(prop_name.to_string(), values);
                    }
                }
            }
        }

        let transparent = block_obj
            .get("transparent")
            .and_then(|t| t.as_bool())
            .unwrap_or(false);

        let emit_light = block_obj
            .get("emitLight")
            .and_then(|l| l.as_u64())
            .unwrap_or(0)
            .min(15) as u8;

        // Default state property values, from the vanilla report's state
        // flagged `"default": true` (converted to `defaultProperties` by
        // tools/mc-data/refresh-block-data.rs).
        let mut default_state = HashMap::new();
        if let Some(defaults) = block_obj
            .get("defaultProperties")
            .and_then(|d| d.as_object())
        {
            for (name, value) in defaults {
                if let Some(value) = value.as_str() {
                    default_state.insert(name.clone(), value.to_string());
                }
            }
        }

        unified_blocks.push(UnifiedBlockData {
            id,
            properties,
            default_state,
            transparent,
            emit_light,
            kind: "minecraft:block".to_string(),
            base_block: None,
            tags: Vec::new(),
            full_cube: false,
            has_block_entity: false,
            bedrock_id: None,
            bedrock_properties: None,
            bedrock_default_state: None,
        });
    }
    Ok(unified_blocks)
}

/// Parse the Bedrock blockStates.json array into per-block property sets.
fn parse_bedrock_states(json_data: &str) -> Result<Vec<UnifiedBlockData>> {
    let parsed: Value =
        serde_json::from_str(json_data).context("Failed to parse Bedrock blockStates.json")?;
    let states_array = parsed
        .as_array()
        .context("Bedrock blockStates.json is not an array")?;

    type PropInfo = (HashMap<String, Vec<String>>, HashMap<String, String>);
    let mut block_info_map: HashMap<String, PropInfo> = HashMap::new();

    for state_entry in states_array {
        if let Some(state_obj) = state_entry.as_object() {
            if let Some(name) = state_obj.get("name").and_then(|n| n.as_str()) {
                let info = block_info_map
                    .entry(name.to_string())
                    .or_insert_with(|| (HashMap::new(), HashMap::new()));

                if let Some(states) = state_obj.get("states").and_then(|s| s.as_object()) {
                    for (prop_name, prop_val_obj) in states {
                        if let Some(val) = prop_val_obj.get("value") {
                            let val_str = match val {
                                Value::Bool(b) => b.to_string(),
                                Value::Number(n) => n.to_string(),
                                Value::String(s) => s.clone(),
                                _ => continue,
                            };
                            let values = info.0.entry(prop_name.clone()).or_default();
                            if !values.contains(&val_str) {
                                values.push(val_str.clone());
                            }
                            // First seen value becomes the default (heuristic)
                            info.1.entry(prop_name.clone()).or_insert(val_str);
                        }
                    }
                }
            }
        }
    }

    Ok(block_info_map
        .into_iter()
        .map(|(name, (properties, default_state))| {
            let id = format!("minecraft:{name}");
            UnifiedBlockData {
                id: id.clone(),
                properties: properties.clone(),
                default_state: default_state.clone(),
                transparent: false,
                emit_light: 0,
                kind: "minecraft:block".to_string(),
                base_block: None,
                tags: Vec::new(),
                full_cube: false,
                has_block_entity: false,
                bedrock_id: Some(id),
                bedrock_properties: Some(properties),
                bedrock_default_state: Some(default_state),
            }
        })
        .collect())
}

/// Attach Bedrock ids/properties to the Java block list (same heuristics as
/// the blockpedia build).
fn merge_bedrock_data(java_blocks: &mut [UnifiedBlockData], bedrock_blocks: Vec<UnifiedBlockData>) {
    let bedrock_map: HashMap<String, UnifiedBlockData> = bedrock_blocks
        .into_iter()
        .map(|b| (b.id.clone(), b))
        .collect();

    for java_block in java_blocks {
        let target_bedrock_id = match java_block.id.as_str() {
            "minecraft:wall_torch" => "minecraft:torch",
            "minecraft:redstone_wall_torch" => "minecraft:redstone_torch",
            "minecraft:soul_wall_torch" => "minecraft:soul_torch",
            "minecraft:grass_block" => "minecraft:grass",
            "minecraft:repeater" => "minecraft:unpowered_repeater",
            "minecraft:comparator" => "minecraft:unpowered_comparator",
            id => id,
        };
        if let Some(bedrock_block) = bedrock_map.get(target_bedrock_id) {
            java_block.bedrock_id = Some(bedrock_block.id.clone());
            java_block.bedrock_properties = Some(bedrock_block.properties.clone());
            java_block.bedrock_default_state = Some(bedrock_block.default_state.clone());
        }
    }
}

/// RGB (0-255) + simplified Oklab, as stored in the color cache.
type CachedColor = (u8, u8, u8, f32, f32, f32);

/// Load the texture-derived color cache and fill remaining holes by
/// inheriting from base materials (stairs/slabs/walls/fences/doors/...).
fn load_colors(
    data_dir: &Path,
    available_block_ids: &[String],
) -> Result<HashMap<String, CachedColor>> {
    let cache_path = data_dir.join("color_cache.json.gz");
    let cache_data = read_gz(&cache_path)?;
    let mut colors: HashMap<String, CachedColor> =
        serde_json::from_str(&cache_data).context("Failed to parse color_cache.json")?;

    // Inheritance pass: blocks without their own texture-derived color take
    // the base material's color.
    let existing = colors.clone();
    let mut inherited = 0usize;
    for block_id in available_block_ids {
        if existing.contains_key(block_id) {
            continue;
        }
        if let Some(base) = base_material_for_block(block_id) {
            if let Some(color) = existing.get(&base) {
                colors.insert(block_id.clone(), *color);
                inherited += 1;
            }
        }
    }
    println!(
        "cargo:warning=blockpedia data: {} cached colors, {} inherited",
        existing.len(),
        inherited
    );
    Ok(colors)
}

/// Base material lookup for color inheritance (verbatim from blockpedia).
fn base_material_for_block(block_id: &str) -> Option<String> {
    let block_name = block_id.strip_prefix("minecraft:").unwrap_or(block_id);

    if block_name.ends_with("_stairs") {
        let base = block_name.replace("_stairs", "");
        return Some(format!("minecraft:{base}"));
    }

    if block_name.ends_with("_slab") {
        let base = block_name.replace("_slab", "");
        return Some(match base.as_str() {
            "petrified_oak" => "minecraft:oak_planks".to_string(),
            "smooth_stone" => "minecraft:stone".to_string(),
            "cut_copper" | "waxed_cut_copper" => "minecraft:copper_block".to_string(),
            "exposed_cut_copper" | "waxed_exposed_cut_copper" => {
                "minecraft:exposed_copper".to_string()
            }
            "weathered_cut_copper" | "waxed_weathered_cut_copper" => {
                "minecraft:weathered_copper".to_string()
            }
            "oxidized_cut_copper" | "waxed_oxidized_cut_copper" => {
                "minecraft:oxidized_copper".to_string()
            }
            "cut_red_sandstone" => "minecraft:red_sandstone".to_string(),
            "cut_sandstone" => "minecraft:sandstone".to_string(),
            "prismarine_brick" => "minecraft:prismarine_bricks".to_string(),
            "nether_brick" => "minecraft:nether_bricks".to_string(),
            "red_nether_brick" => "minecraft:red_nether_bricks".to_string(),
            "polished_blackstone_brick" => "minecraft:polished_blackstone_bricks".to_string(),
            "end_stone_brick" => "minecraft:end_stone_bricks".to_string(),
            "stone_brick" => "minecraft:stone_bricks".to_string(),
            "mossy_stone_brick" => "minecraft:mossy_stone_bricks".to_string(),
            "deepslate_brick" => "minecraft:deepslate_bricks".to_string(),
            "deepslate_tile" => "minecraft:deepslate_tiles".to_string(),
            "tuff_brick" => "minecraft:tuff_bricks".to_string(),
            "bamboo_mosaic" => "minecraft:bamboo_planks".to_string(),
            _ => format!("minecraft:{base}"),
        });
    }

    if block_name.ends_with("_wall") {
        let base = block_name.replace("_wall", "");
        return Some(match base.as_str() {
            "stone_brick" => "minecraft:stone_bricks".to_string(),
            "mossy_stone_brick" => "minecraft:mossy_stone_bricks".to_string(),
            "deepslate_brick" => "minecraft:deepslate_bricks".to_string(),
            "deepslate_tile" => "minecraft:deepslate_tiles".to_string(),
            "brick" => "minecraft:bricks".to_string(),
            "mud_brick" => "minecraft:mud_bricks".to_string(),
            "nether_brick" => "minecraft:nether_bricks".to_string(),
            "red_nether_brick" => "minecraft:red_nether_bricks".to_string(),
            "polished_blackstone_brick" => "minecraft:polished_blackstone_bricks".to_string(),
            "end_stone_brick" => "minecraft:end_stone_bricks".to_string(),
            "tuff_brick" => "minecraft:tuff_bricks".to_string(),
            _ => format!("minecraft:{base}"),
        });
    }

    if block_name.ends_with("_fence") && !block_name.ends_with("_fence_gate") {
        let base = block_name.replace("_fence", "");
        return Some(match base.as_str() {
            "nether_brick" => "minecraft:nether_bricks".to_string(),
            _ => format!("minecraft:{base}_planks"),
        });
    }

    if block_name.ends_with("_fence_gate") {
        let base = block_name.replace("_fence_gate", "");
        return Some(format!("minecraft:{base}_planks"));
    }

    if block_name.ends_with("_door") || block_name.ends_with("_trapdoor") {
        let suffix = if block_name.ends_with("_trapdoor") {
            "_trapdoor"
        } else {
            "_door"
        };
        let base = block_name.replace(suffix, "");
        return Some(match base.as_str() {
            "iron" => "minecraft:iron_block".to_string(),
            "copper" | "waxed_copper" => "minecraft:copper_block".to_string(),
            "exposed_copper" | "waxed_exposed_copper" => "minecraft:exposed_copper".to_string(),
            "weathered_copper" | "waxed_weathered_copper" => {
                "minecraft:weathered_copper".to_string()
            }
            "oxidized_copper" | "waxed_oxidized_copper" => "minecraft:oxidized_copper".to_string(),
            _ => format!("minecraft:{base}_planks"),
        });
    }

    None
}

fn write_deflate_blob(path: &Path, raw: &[u8]) -> Result<usize> {
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
    enc.write_all(raw)?;
    let compressed = enc.finish()?;
    std::fs::write(path, &compressed)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    Ok(compressed.len())
}

/// String interner for compact binary tables.
/// Encodes each string with a 1-byte header when `stripped_len < 128`:
/// - bit 7 (`0x80`): prepend `"minecraft:"` on decode
/// - bits 0..7: byte length (`0..127`)
/// If `stripped_len >= 128`, writes `0x7F` (or `0xFF` with mc prefix) followed by u16 LE length.
struct StringPool {
    list: Vec<String>,
    map: HashMap<String, u16>,
}

impl StringPool {
    fn new() -> Self {
        Self {
            list: Vec::new(),
            map: HashMap::new(),
        }
    }

    fn intern(&mut self, s: &str) -> u16 {
        if let Some(&id) = self.map.get(s) {
            return id;
        }
        let id = u16::try_from(self.list.len()).expect("string pool overflow (>65535)");
        self.list.push(s.to_string());
        self.map.insert(s.to_string(), id);
        id
    }

    fn write_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.list.len() as u16).to_le_bytes());
        for s in &self.list {
            let (mc_bit, body) = match s.strip_prefix("minecraft:") {
                Some(rest) => (0x80u8, rest.as_bytes()),
                None => (0x00u8, s.as_bytes()),
            };
            if body.len() < 127 {
                out.push(mc_bit | (body.len() as u8));
            } else {
                out.push(mc_bit | 0x7F);
                out.extend_from_slice(&(body.len() as u16).to_le_bytes());
            }
            out.extend_from_slice(body);
        }
    }
}

/// Emit `block_table.bin.z`: compact raw-deflated binary block table replacing
/// the 2.1 MB generated `block_table.rs` PHF source.
fn generate_block_table(
    out_dir: &str,
    unified_blocks: &[UnifiedBlockData],
    colors: &HashMap<String, CachedColor>,
) -> Result<()> {
    let mut blocks: Vec<&UnifiedBlockData> = unified_blocks.iter().collect();
    blocks.sort_by(|a, b| a.id.cmp(&b.id));

    let mut strings = StringPool::new();
    let mut val_lists: Vec<Vec<u16>> = Vec::new();
    let mut val_list_map: HashMap<Vec<u16>, u16> = HashMap::new();
    let mut intern_val_list = |vals: &[String], strings: &mut StringPool| -> u16 {
        let ids: Vec<u16> = vals.iter().map(|v| strings.intern(v)).collect();
        if let Some(&id) = val_list_map.get(&ids) {
            return id;
        }
        let id = u16::try_from(val_lists.len()).expect("val_list pool overflow");
        val_lists.push(ids.clone());
        val_list_map.insert(ids, id);
        id
    };

    struct EncBlock {
        id: u16,
        flags: u8,
        emit_light: u8,
        kind: u16,
        base_block: Option<u16>,
        rgb: Option<[u8; 3]>,
        tags: Vec<u16>,
        props: Vec<(u16, u16)>,
        defaults: Vec<(u16, u16)>,
        bedrock: Option<(u16, Vec<(u16, u16)>, Vec<(u16, u16)>)>,
    }

    let mut enc_blocks = Vec::with_capacity(blocks.len());
    for b in &blocks {
        let id = strings.intern(&b.id);
        let kind = strings.intern(&b.kind);
        let base_block = b.base_block.as_deref().map(|s| strings.intern(s));
        let rgb = colors.get(&b.id).map(|&(r, g, bl, _, _, _)| [r, g, bl]);

        let mut tags: Vec<u16> = b.tags.iter().map(|t| strings.intern(t)).collect();
        tags.sort_unstable();

        let mut props: Vec<(&String, &Vec<String>)> = b.properties.iter().collect();
        props.sort_by(|a, b| a.0.cmp(b.0));
        let props: Vec<(u16, u16)> = props
            .into_iter()
            .map(|(k, vs)| {
                let kid = strings.intern(k);
                let vlid = intern_val_list(vs, &mut strings);
                (kid, vlid)
            })
            .collect();

        let mut defaults: Vec<(&String, &String)> = b.default_state.iter().collect();
        defaults.sort_by(|a, b| a.0.cmp(b.0));
        let defaults: Vec<(u16, u16)> = defaults
            .into_iter()
            .map(|(k, v)| (strings.intern(k), strings.intern(v)))
            .collect();

        let bedrock = b.bedrock_id.as_deref().map(|bid| {
            let bid_id = strings.intern(bid);
            let mut bprops: Vec<(&String, &Vec<String>)> = b
                .bedrock_properties
                .as_ref()
                .map(|m| m.iter().collect())
                .unwrap_or_default();
            bprops.sort_by(|a, b| a.0.cmp(b.0));
            let bprops = bprops
                .into_iter()
                .map(|(k, vs)| {
                    let kid = strings.intern(k);
                    let vlid = intern_val_list(vs, &mut strings);
                    (kid, vlid)
                })
                .collect();

            let mut bdefs: Vec<(&String, &String)> = b
                .bedrock_default_state
                .as_ref()
                .map(|m| m.iter().collect())
                .unwrap_or_default();
            bdefs.sort_by(|a, b| a.0.cmp(b.0));
            let bdefs = bdefs
                .into_iter()
                .map(|(k, v)| (strings.intern(k), strings.intern(v)))
                .collect();

            (bid_id, bprops, bdefs)
        });

        let mut flags = 0u8;
        if b.transparent {
            flags |= 1 << 0;
        }
        if b.full_cube {
            flags |= 1 << 1;
        }
        if b.has_block_entity {
            flags |= 1 << 2;
        }
        if base_block.is_some() {
            flags |= 1 << 3;
        }
        if rgb.is_some() {
            flags |= 1 << 4;
        }
        if bedrock.is_some() {
            flags |= 1 << 5;
        }

        enc_blocks.push(EncBlock {
            id,
            flags,
            emit_light: b.emit_light,
            kind,
            base_block,
            rgb,
            tags,
            props,
            defaults,
            bedrock,
        });
    }

    let mut buf = Vec::with_capacity(128 * 1024);
    strings.write_to(&mut buf);

    buf.extend_from_slice(&(val_lists.len() as u16).to_le_bytes());
    for vl in &val_lists {
        buf.push(u8::try_from(vl.len()).expect("prop value list > 255"));
        for &sid in vl {
            buf.extend_from_slice(&sid.to_le_bytes());
        }
    }

    buf.extend_from_slice(&(enc_blocks.len() as u16).to_le_bytes());
    for eb in &enc_blocks {
        buf.extend_from_slice(&eb.id.to_le_bytes());
        buf.push(eb.flags);
        buf.push(eb.emit_light);
        buf.extend_from_slice(&eb.kind.to_le_bytes());
        if let Some(base) = eb.base_block {
            buf.extend_from_slice(&base.to_le_bytes());
        }
        if let Some(rgb) = eb.rgb {
            buf.extend_from_slice(&rgb);
        }
        buf.push(u8::try_from(eb.tags.len()).expect("block tags > 255"));
        for &t in &eb.tags {
            buf.extend_from_slice(&t.to_le_bytes());
        }
        buf.push(u8::try_from(eb.props.len()).expect("block props > 255"));
        for &(k, vl) in &eb.props {
            buf.extend_from_slice(&k.to_le_bytes());
            buf.extend_from_slice(&vl.to_le_bytes());
        }
        buf.push(u8::try_from(eb.defaults.len()).expect("block defaults > 255"));
        for &(k, v) in &eb.defaults {
            buf.extend_from_slice(&k.to_le_bytes());
            buf.extend_from_slice(&v.to_le_bytes());
        }
        if let Some((bid, bprops, bdefs)) = &eb.bedrock {
            buf.extend_from_slice(&bid.to_le_bytes());
            buf.push(u8::try_from(bprops.len()).expect("bedrock props > 255"));
            for &(k, vl) in bprops {
                buf.extend_from_slice(&k.to_le_bytes());
                buf.extend_from_slice(&vl.to_le_bytes());
            }
            buf.push(u8::try_from(bdefs.len()).expect("bedrock defaults > 255"));
            for &(k, v) in bdefs {
                buf.extend_from_slice(&k.to_le_bytes());
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
    }

    let blob_path = Path::new(out_dir).join("block_table.bin.z");
    let compressed_len = write_deflate_blob(&blob_path, &buf)?;
    println!(
        "cargo:warning=blockpedia data: packed {} blocks ({} B raw -> {} B deflate)",
        enc_blocks.len(),
        buf.len(),
        compressed_len
    );
    Ok(())
}

/// Emit `bedrock_mappings.bin.z`: columnar delta-coded interned binary blob
/// (raw deflate) replacing the 11 MB `bedrock_mappings.rs` PHF source.
/// Stores all Java->Bedrock pairs losslessly in original order so both J2B
/// and B2J (first-seen Java state per Bedrock state) are reconstructed identically.
fn generate_bedrock_mappings(out_dir: &str, data_dir: &Path) -> Result<()> {
    let geyser_data = read_gz(&data_dir.join("geyser_mappings.json.gz"))?;
    let parsed: Value =
        serde_json::from_str(&geyser_data).context("Failed to parse geyser_mappings.json")?;
    let mappings = parsed
        .get("mappings")
        .and_then(|m| m.as_array())
        .context("Invalid Geyser mappings format (missing 'mappings' array)")?;

    let mut names = StringPool::new();
    let mut kvs = StringPool::new();

    // Unique bedrock states in exact first-appearance order (preserves B2J tiebreak).
    let mut bstate_to_id: HashMap<(u16, Vec<u16>), u16> = HashMap::new();
    let mut bstates: Vec<(u16, Vec<u16>)> = Vec::new();
    let mut j_entries: Vec<(u16, Vec<u16>, u16)> = Vec::with_capacity(mappings.len());

    for mapping in mappings {
        let java_state_obj = mapping.get("java_state").and_then(|s| s.as_object());
        let bedrock_state_obj = mapping.get("bedrock_state").and_then(|s| s.as_object());

        if let (Some(java), Some(bedrock)) = (java_state_obj, bedrock_state_obj) {
            let java_name = java.get("Name").and_then(|n| n.as_str()).unwrap_or("");
            let jname_id = names.intern(java_name);

            let mut jprops: Vec<String> = java
                .get("Properties")
                .and_then(|p| p.as_object())
                .map(|props| {
                    props
                        .iter()
                        .map(|(k, v)| format!("{}={}", k, v.as_str().unwrap_or("")))
                        .collect()
                })
                .unwrap_or_default();
            jprops.sort();
            let jkv_ids: Vec<u16> = jprops.iter().map(|s| kvs.intern(s)).collect();

            let bedrock_id_raw = bedrock
                .get("bedrock_identifier")
                .and_then(|n| n.as_str())
                .unwrap_or("");
            let bedrock_id = if !bedrock_id_raw.contains(':') {
                format!("minecraft:{bedrock_id_raw}")
            } else {
                bedrock_id_raw.to_string()
            };
            let bname_id = names.intern(&bedrock_id);

            let mut bprops: Vec<String> = bedrock
                .get("state")
                .and_then(|s| s.as_object())
                .map(|props| {
                    props
                        .iter()
                        .map(|(k, v)| {
                            let val_str = match v {
                                Value::Bool(b) => b.to_string(),
                                Value::Number(n) => n.to_string(),
                                Value::String(s) => s.clone(),
                                _ => v.to_string(),
                            };
                            format!("{}={}", k, val_str)
                        })
                        .collect()
                })
                .unwrap_or_default();
            bprops.sort();
            let bkv_ids: Vec<u16> = bprops.iter().map(|s| kvs.intern(s)).collect();

            let bkey = (bname_id, bkv_ids);
            let bsid = match bstate_to_id.get(&bkey) {
                Some(&id) => id,
                None => {
                    let id = u16::try_from(bstates.len()).expect("bedrock states > 65535");
                    bstates.push(bkey.clone());
                    bstate_to_id.insert(bkey, id);
                    id
                }
            };

            j_entries.push((jname_id, jkv_ids, bsid));
        }
    }

    // Columnar delta layout (compresses to ~50 KB with deflate level 9)
    let mut buf = Vec::with_capacity(700 * 1024);
    names.write_to(&mut buf);
    kvs.write_to(&mut buf);

    // Bedrock states (columnar)
    buf.extend_from_slice(&(bstates.len() as u16).to_le_bytes());
    let mut prev = 0u16;
    for &(bnid, _) in &bstates {
        buf.extend_from_slice(&bnid.wrapping_sub(prev).to_le_bytes());
        prev = bnid;
    }
    for (_, bkvs) in &bstates {
        buf.push(u8::try_from(bkvs.len()).expect("bstate props > 255"));
    }
    for (_, bkvs) in &bstates {
        for &kvid in bkvs {
            buf.extend_from_slice(&kvid.to_le_bytes());
        }
    }

    // Java->Bedrock entries (columnar)
    buf.extend_from_slice(&(j_entries.len() as u32).to_le_bytes());
    let mut prev_j = 0u16;
    for &(jnid, _, _) in &j_entries {
        buf.extend_from_slice(&jnid.wrapping_sub(prev_j).to_le_bytes());
        prev_j = jnid;
    }
    for (_, jkvs, _) in &j_entries {
        buf.push(u8::try_from(jkvs.len()).expect("jstate props > 255"));
    }
    for (_, jkvs, _) in &j_entries {
        for &kvid in jkvs {
            buf.extend_from_slice(&kvid.to_le_bytes());
        }
    }
    let mut prev_b = 0u16;
    for &(_, _, bsid) in &j_entries {
        buf.extend_from_slice(&bsid.wrapping_sub(prev_b).to_le_bytes());
        prev_b = bsid;
    }

    let blob_path = Path::new(out_dir).join("bedrock_mappings.bin.z");
    let compressed_len = write_deflate_blob(&blob_path, &buf)?;
    println!(
        "cargo:warning=blockpedia data: packed {} J2B / {} B2J mappings ({} B raw -> {} B deflate)",
        j_entries.len(),
        bstates.len(),
        buf.len(),
        compressed_len
    );
    Ok(())
}

/// Simple token reader for `src/dataconverter/flattening/data.rs` (generated by
/// `tools/extract_flattening.py`) so we can pack all 8 static tables into a
/// ~22 KB raw-deflate binary blob instead of ~270 KB of static fat-pointer rodata.
struct RsDataCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> RsDataCursor<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws_and_comments(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if b == b'/' && self.pos + 1 < self.bytes.len() && self.bytes[self.pos + 1] == b'/' {
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn seek_after(&mut self, needle: &str) -> Result<()> {
        let rest = std::str::from_utf8(&self.bytes[self.pos..])?;
        let idx = rest
            .find(needle)
            .with_context(|| format!("flattening data.rs: could not find `{needle}`"))?;
        self.pos += idx + needle.len();
        Ok(())
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws_and_comments();
        self.bytes.get(self.pos).copied()
    }

    fn expect_byte(&mut self, expected: u8) -> Result<()> {
        self.skip_ws_and_comments();
        let got = self.bytes.get(self.pos).copied();
        if got != Some(expected) {
            anyhow::bail!(
                "flattening data.rs: expected '{}' at byte {}, got {:?}",
                expected as char,
                self.pos,
                got.map(|b| b as char)
            );
        }
        self.pos += 1;
        Ok(())
    }

    fn eat_ident(&mut self, expected: &str) -> Result<()> {
        self.skip_ws_and_comments();
        let end = self.pos + expected.len();
        if end <= self.bytes.len() && &self.bytes[self.pos..end] == expected.as_bytes() {
            self.pos = end;
            Ok(())
        } else {
            anyhow::bail!(
                "flattening data.rs: expected `{expected}` at byte {}",
                self.pos
            )
        }
    }

    fn parse_str(&mut self) -> Result<String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    other => anyhow::bail!("unsupported escape \\{}", other as char),
                }
            } else {
                out.push(b as char);
            }
        }
        anyhow::bail!("unterminated string literal in flattening data.rs")
    }

    fn parse_i32(&mut self) -> Result<i32> {
        self.skip_ws_and_comments();
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])?;
        s.parse::<i32>()
            .with_context(|| format!("invalid int `{s}` at byte {start}"))
    }

    fn parse_flat_state(&mut self) -> Result<(String, Vec<(String, String)>)> {
        self.eat_ident("FlatState")?;
        self.expect_byte(b'{')?;
        self.eat_ident("name")?;
        self.expect_byte(b':')?;
        let name = self.parse_str()?;
        self.expect_byte(b',')?;
        self.eat_ident("props")?;
        self.expect_byte(b':')?;
        self.expect_byte(b'&')?;
        self.expect_byte(b'[')?;
        let mut props = Vec::new();
        while self.peek() != Some(b']') {
            self.expect_byte(b'(')?;
            let k = self.parse_str()?;
            self.expect_byte(b',')?;
            let v = self.parse_str()?;
            if self.peek() == Some(b',') {
                self.pos += 1;
            }
            self.expect_byte(b')')?;
            props.push((k, v));
            if self.peek() == Some(b',') {
                self.pos += 1;
            }
        }
        self.expect_byte(b']')?;
        if self.peek() == Some(b',') {
            self.pos += 1;
        }
        self.expect_byte(b'}')?;
        Ok((name, props))
    }
}

fn generate_flattening_data(out_dir: &str, manifest_dir: &str) -> Result<()> {
    let data_rs_path = Path::new(manifest_dir)
        .join("src")
        .join("dataconverter")
        .join("flattening")
        .join("data.rs");
    println!("cargo:rerun-if-changed=src/dataconverter/flattening/data.rs");

    let src = std::fs::read_to_string(&data_rs_path)
        .with_context(|| format!("Failed to read {}", data_rs_path.display()))?;
    let mut cur = RsDataCursor::new(&src);

    let mut strings = StringPool::new();
    let mut kv_lists: Vec<Vec<(u16, u16)>> = Vec::new();
    let mut kv_list_map: HashMap<Vec<(u16, u16)>, u16> = HashMap::new();
    let mut intern_kvs = |props: &[(String, String)], strings: &mut StringPool| -> u16 {
        let ids: Vec<(u16, u16)> = props
            .iter()
            .map(|(k, v)| (strings.intern(k), strings.intern(v)))
            .collect();
        if let Some(&id) = kv_list_map.get(&ids) {
            return id;
        }
        let id = u16::try_from(kv_lists.len()).expect("flattening kv_lists overflow");
        kv_lists.push(ids.clone());
        kv_list_map.insert(ids, id);
        id
    };

    // 1. REGISTRATIONS
    cur.seek_after("static REGISTRATIONS:")?;
    cur.seek_after("= &[")?;
    let mut regs: Vec<(u16, u16, u16, Vec<(u16, u16)>)> = Vec::new();
    while cur.peek() != Some(b']') {
        cur.eat_ident("Registration")?;
        cur.expect_byte(b'{')?;
        cur.eat_ident("id")?;
        cur.expect_byte(b':')?;
        let id = cur.parse_i32()? as u16;
        cur.expect_byte(b',')?;
        cur.eat_ident("flat")?;
        cur.expect_byte(b':')?;
        let (fname, fprops) = cur.parse_flat_state()?;
        let fname_id = strings.intern(&fname);
        let fprops_id = intern_kvs(&fprops, &mut strings);
        cur.expect_byte(b',')?;
        cur.eat_ident("pres")?;
        cur.expect_byte(b':')?;
        cur.expect_byte(b'&')?;
        cur.expect_byte(b'[')?;
        let mut pres = Vec::new();
        while cur.peek() != Some(b']') {
            let (pname, pprops) = cur.parse_flat_state()?;
            let pname_id = strings.intern(&pname);
            let pprops_id = intern_kvs(&pprops, &mut strings);
            pres.push((pname_id, pprops_id));
            if cur.peek() == Some(b',') {
                cur.pos += 1;
            }
        }
        cur.expect_byte(b']')?;
        if cur.peek() == Some(b',') {
            cur.pos += 1;
        }
        cur.expect_byte(b'}')?;
        if cur.peek() == Some(b',') {
            cur.pos += 1;
        }
        regs.push((id, fname_id, fprops_id, pres));
    }

    // Helper for &[(&str, &str)]
    let parse_str_pair_table = |cur: &mut RsDataCursor,
                                name: &str,
                                strings: &mut StringPool|
     -> Result<Vec<(u16, u16)>> {
        cur.seek_after(name)?;
        cur.seek_after("= &[")?;
        let mut out = Vec::new();
        while cur.peek() != Some(b']') {
            cur.expect_byte(b'(')?;
            let k = cur.parse_str()?;
            cur.expect_byte(b',')?;
            let v = cur.parse_str()?;
            if cur.peek() == Some(b',') {
                cur.pos += 1;
            }
            cur.expect_byte(b')')?;
            out.push((strings.intern(&k), strings.intern(&v)));
            if cur.peek() == Some(b',') {
                cur.pos += 1;
            }
        }
        Ok(out)
    };

    // 2. FLATTEN_ITEM_MAP
    let flatten_item_map = parse_str_pair_table(&mut cur, "static FLATTEN_ITEM_MAP:", &mut strings)?;

    // 3. ITEMS_WITH_DAMAGE
    cur.seek_after("static ITEMS_WITH_DAMAGE:")?;
    cur.seek_after("= &[")?;
    let mut items_with_damage = Vec::new();
    while cur.peek() != Some(b']') {
        let s = cur.parse_str()?;
        items_with_damage.push(strings.intern(&s));
        if cur.peek() == Some(b',') {
            cur.pos += 1;
        }
    }

    // 4. SPAWN_EGG_MAP
    let spawn_egg_map = parse_str_pair_table(&mut cur, "static SPAWN_EGG_MAP:", &mut strings)?;

    // 5. ENTITY_BLOCK_NAME_TO_ID
    cur.seek_after("static ENTITY_BLOCK_NAME_TO_ID:")?;
    cur.seek_after("= &[")?;
    let mut entity_block_name_to_id = Vec::new();
    while cur.peek() != Some(b']') {
        cur.expect_byte(b'(')?;
        let k = cur.parse_str()?;
        cur.expect_byte(b',')?;
        let v = cur.parse_i32()?;
        if cur.peek() == Some(b',') {
            cur.pos += 1;
        }
        cur.expect_byte(b')')?;
        entity_block_name_to_id.push((strings.intern(&k), v));
        if cur.peek() == Some(b',') {
            cur.pos += 1;
        }
    }

    // Helper for &[(i32, &str)]
    let parse_i32_str_table = |cur: &mut RsDataCursor,
                               name: &str,
                               strings: &mut StringPool|
     -> Result<Vec<(i32, u16)>> {
        cur.seek_after(name)?;
        cur.seek_after("= &[")?;
        let mut out = Vec::new();
        while cur.peek() != Some(b']') {
            cur.expect_byte(b'(')?;
            let k = cur.parse_i32()?;
            cur.expect_byte(b',')?;
            let v = cur.parse_str()?;
            if cur.peek() == Some(b',') {
                cur.pos += 1;
            }
            cur.expect_byte(b')')?;
            out.push((k, strings.intern(&v)));
            if cur.peek() == Some(b',') {
                cur.pos += 1;
            }
        }
        Ok(out)
    };

    // 6-8. ITEM_NAMES_BY_ID, POTION_NAMES_BY_ID, SPAWN_EGG_NAME_BY_ID
    let item_names_by_id = parse_i32_str_table(&mut cur, "static ITEM_NAMES_BY_ID:", &mut strings)?;
    let potion_names_by_id =
        parse_i32_str_table(&mut cur, "static POTION_NAMES_BY_ID:", &mut strings)?;
    let spawn_egg_name_by_id =
        parse_i32_str_table(&mut cur, "static SPAWN_EGG_NAME_BY_ID:", &mut strings)?;

    let mut buf = Vec::with_capacity(96 * 1024);
    strings.write_to(&mut buf);

    buf.extend_from_slice(&(kv_lists.len() as u16).to_le_bytes());
    for kvl in &kv_lists {
        buf.push(u8::try_from(kvl.len()).expect("kv_list > 255"));
        for &(k, v) in kvl {
            buf.extend_from_slice(&k.to_le_bytes());
            buf.extend_from_slice(&v.to_le_bytes());
        }
    }

    buf.extend_from_slice(&(regs.len() as u16).to_le_bytes());
    for (id, fname, fprops, pres) in &regs {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(&fname.to_le_bytes());
        buf.extend_from_slice(&fprops.to_le_bytes());
        buf.push(u8::try_from(pres.len()).expect("pres > 255"));
        for &(pn, pp) in pres {
            buf.extend_from_slice(&pn.to_le_bytes());
            buf.extend_from_slice(&pp.to_le_bytes());
        }
    }

    let write_pair_tbl = |buf: &mut Vec<u8>, tbl: &[(u16, u16)]| {
        buf.extend_from_slice(&(tbl.len() as u16).to_le_bytes());
        for &(k, v) in tbl {
            buf.extend_from_slice(&k.to_le_bytes());
            buf.extend_from_slice(&v.to_le_bytes());
        }
    };
    write_pair_tbl(&mut buf, &flatten_item_map);
    buf.extend_from_slice(&(items_with_damage.len() as u16).to_le_bytes());
    for &s in &items_with_damage {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    write_pair_tbl(&mut buf, &spawn_egg_map);

    buf.extend_from_slice(&(entity_block_name_to_id.len() as u16).to_le_bytes());
    for &(k, v) in &entity_block_name_to_id {
        buf.extend_from_slice(&k.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    }

    let write_i32_str_tbl = |buf: &mut Vec<u8>, tbl: &[(i32, u16)]| {
        buf.extend_from_slice(&(tbl.len() as u16).to_le_bytes());
        for &(k, v) in tbl {
            buf.extend_from_slice(&k.to_le_bytes());
            buf.extend_from_slice(&v.to_le_bytes());
        }
    };
    write_i32_str_tbl(&mut buf, &item_names_by_id);
    write_i32_str_tbl(&mut buf, &potion_names_by_id);
    write_i32_str_tbl(&mut buf, &spawn_egg_name_by_id);

    let blob_path = Path::new(out_dir).join("flattening_data.bin.z");
    let compressed_len = write_deflate_blob(&blob_path, &buf)?;
    println!(
        "cargo:warning=flattening data: packed {} regs ({} B raw -> {} B deflate)",
        regs.len(),
        buf.len(),
        compressed_len
    );
    Ok(())
}

fn main() -> Result<()> {
    let out_dir = env::var("OUT_DIR").unwrap();
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let data_dir = Path::new(&manifest_dir).join("data").join("blockpedia");

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=data/blockpedia/prismarinejs_blocks.json.gz");
    println!("cargo:rerun-if-changed=data/blockpedia/bedrock_block_states.json.gz");
    println!("cargo:rerun-if-changed=data/blockpedia/geyser_mappings.json.gz");
    println!("cargo:rerun-if-changed=data/blockpedia/color_cache.json.gz");
    println!("cargo:rerun-if-changed=data/blockpedia/block_semantics.json.gz");

    let prismarine_json = read_gz(&data_dir.join("prismarinejs_blocks.json.gz"))?;
    let mut java_blocks = parse_prismarine(&prismarine_json)?;

    let semantics_json = read_gz(&data_dir.join("block_semantics.json.gz"))?;
    let semantics = parse_semantics(&semantics_json)?;
    merge_semantics(&mut java_blocks, &semantics);

    let bedrock_json = read_gz(&data_dir.join("bedrock_block_states.json.gz"))?;
    let bedrock_blocks = parse_bedrock_states(&bedrock_json)?;
    merge_bedrock_data(&mut java_blocks, bedrock_blocks);

    let available_block_ids: Vec<String> = java_blocks.iter().map(|b| b.id.clone()).collect();
    let colors = load_colors(&data_dir, &available_block_ids)?;

    generate_block_table(&out_dir, &java_blocks, &colors)?;
    generate_bedrock_mappings(&out_dir, &data_dir)?;
    generate_flattening_data(&out_dir, &manifest_dir)?;

    Ok(())
}
