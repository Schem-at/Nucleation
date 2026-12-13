//! Lazy compact loader for the embedded Blockpedia block & tag tables.
//!
//! `build.rs` packs `prismarinejs_blocks.json.gz`, `block_semantics.json.gz`,
//! `color_cache.json.gz`, and `bedrock_block_states.json.gz` into a ~45 KB
//! raw-deflated binary blob (`block_table.bin.z`, down from ~520 KB of static
//! `BlockFacts` structs, PHF maps, and duplicated tag slices).

use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use super::bedrock_mapping::{inflate_raw, BinReader};
use super::{BedrockData, BlockFacts, ColorData, Extras};

static BLOCK_TABLE_BLOB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/block_table.bin.z"));

struct LoadedBlockTable {
    blocks: FxHashMap<&'static str, &'static BlockFacts>,
    tags: FxHashMap<&'static str, &'static [&'static str]>,
}

static TABLE: OnceLock<LoadedBlockTable> = OnceLock::new();

fn rgb_to_oklab(rgb: [u8; 3]) -> [f32; 3] {
    let r = rgb[0] as f32 / 255.0;
    let g = rgb[1] as f32 / 255.0;
    let b = rgb[2] as f32 / 255.0;
    let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let a = (r - g) * 0.5;
    let b_val = (r + g - 2.0 * b) * 0.25;
    [l, a, b_val]
}

fn oklab_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dl = a[0] - b[0];
    let da = a[1] - b[1];
    let db = a[2] - b[2];
    (dl * dl + da * da + db * db).sqrt()
}

fn load_table() -> &'static LoadedBlockTable {
    TABLE.get_or_init(|| {
        let raw = inflate_raw(BLOCK_TABLE_BLOB);
        let mut r = BinReader::new(&raw);

        let strings = r.read_string_pool_static();

        let vl_count = r.read_u16() as usize;
        let mut val_lists: Vec<&'static [&'static str]> = Vec::with_capacity(vl_count);
        for _ in 0..vl_count {
            let n = r.read_u8() as usize;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(strings[r.read_u16() as usize]);
            }
            val_lists.push(Box::leak(v.into_boxed_slice()));
        }

        let block_count = r.read_u16() as usize;
        let mut facts_vec: Vec<BlockFacts> = Vec::with_capacity(block_count);
        let mut tag_index: BTreeMap<&'static str, Vec<&'static str>> = BTreeMap::new();

        for _ in 0..block_count {
            let id = strings[r.read_u16() as usize];
            let flags = r.read_u8();
            let transparent = (flags & (1 << 0)) != 0;
            let full_cube = (flags & (1 << 1)) != 0;
            let has_block_entity = (flags & (1 << 2)) != 0;
            let has_base = (flags & (1 << 3)) != 0;
            let has_color = (flags & (1 << 4)) != 0;
            let has_bedrock = (flags & (1 << 5)) != 0;

            let emit_light = r.read_u8();
            let kind = strings[r.read_u16() as usize];
            let base_block = if has_base {
                Some(strings[r.read_u16() as usize])
            } else {
                None
            };
            let color = if has_color {
                let rgb = [r.read_u8(), r.read_u8(), r.read_u8()];
                Some(ColorData {
                    rgb,
                    oklab: rgb_to_oklab(rgb),
                })
            } else {
                None
            };

            let n_tags = r.read_u8() as usize;
            let mut block_tags = Vec::with_capacity(n_tags);
            for _ in 0..n_tags {
                let tag = strings[r.read_u16() as usize];
                block_tags.push(tag);
                tag_index.entry(tag).or_default().push(id);
            }
            let tags_slice: &'static [&'static str] = if block_tags.is_empty() {
                &[]
            } else {
                Box::leak(block_tags.into_boxed_slice())
            };

            let n_props = r.read_u8() as usize;
            let mut props = Vec::with_capacity(n_props);
            for _ in 0..n_props {
                let k = strings[r.read_u16() as usize];
                let vl = val_lists[r.read_u16() as usize];
                props.push((k, vl));
            }
            let props_slice: &'static [(&'static str, &'static [&'static str])] =
                if props.is_empty() {
                    &[]
                } else {
                    Box::leak(props.into_boxed_slice())
                };

            let n_defs = r.read_u8() as usize;
            let mut defs = Vec::with_capacity(n_defs);
            for _ in 0..n_defs {
                let k = strings[r.read_u16() as usize];
                let v = strings[r.read_u16() as usize];
                defs.push((k, v));
            }
            let defs_slice: &'static [(&'static str, &'static str)] = if defs.is_empty() {
                &[]
            } else {
                Box::leak(defs.into_boxed_slice())
            };

            let bedrock = if has_bedrock {
                let bid = strings[r.read_u16() as usize];
                let nb_props = r.read_u8() as usize;
                let mut bprops = Vec::with_capacity(nb_props);
                for _ in 0..nb_props {
                    let k = strings[r.read_u16() as usize];
                    let vl = val_lists[r.read_u16() as usize];
                    bprops.push((k, vl));
                }
                let bprops_slice: &'static [(&'static str, &'static [&'static str])] =
                    if bprops.is_empty() {
                        &[]
                    } else {
                        Box::leak(bprops.into_boxed_slice())
                    };
                let nb_defs = r.read_u8() as usize;
                let mut bdefs = Vec::with_capacity(nb_defs);
                for _ in 0..nb_defs {
                    let k = strings[r.read_u16() as usize];
                    let v = strings[r.read_u16() as usize];
                    bdefs.push((k, v));
                }
                let bdefs_slice: &'static [(&'static str, &'static str)] = if bdefs.is_empty() {
                    &[]
                } else {
                    Box::leak(bdefs.into_boxed_slice())
                };
                Some(BedrockData {
                    id: bid,
                    properties: bprops_slice,
                    default_state: bdefs_slice,
                })
            } else {
                None
            };

            let items = super::placement_rules(id).unwrap_or_default();
            let primary = items.first();
            facts_vec.push(BlockFacts {
                item: primary.map(|r| r.item),
                item_count: primary.map_or(super::ItemCount::Fixed(0), |r| r.item_count),
                stack_size: primary.map(|r| r.stack_size),
                items,
                id,
                properties: props_slice,
                default_state: defs_slice,
                transparent,
                emit_light,
                kind,
                base_block,
                tags: tags_slice,
                full_cube,
                has_block_entity,
                extras: Extras {
                    mock_data: None,
                    color,
                    bedrock,
                },
            });
        }

        let leaked_facts: &'static [BlockFacts] = Box::leak(facts_vec.into_boxed_slice());
        let mut blocks: FxHashMap<&'static str, &'static BlockFacts> =
            FxHashMap::with_capacity_and_hasher(leaked_facts.len(), Default::default());
        for f in leaked_facts {
            blocks.insert(f.id, f);
        }

        let mut tags: FxHashMap<&'static str, &'static [&'static str]> =
            FxHashMap::with_capacity_and_hasher(tag_index.len(), Default::default());
        for (tag, ids) in tag_index {
            tags.insert(tag, Box::leak(ids.into_boxed_slice()));
        }

        LoadedBlockTable { blocks, tags }
    })
}

/// Drop-in replacement for `phf::Map<&'static str, &'static BlockFacts>`.
pub struct BlockMap;

impl BlockMap {
    pub fn get<K: AsRef<str> + ?Sized>(&self, key: &K) -> Option<&&'static BlockFacts> {
        load_table().blocks.get(key.as_ref())
    }

    pub fn contains_key<K: AsRef<str> + ?Sized>(&self, key: &K) -> bool {
        load_table().blocks.contains_key(key.as_ref())
    }

    pub fn len(&self) -> usize {
        load_table().blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        load_table().blocks.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &&'static str> {
        load_table().blocks.keys()
    }

    pub fn values(&self) -> impl Iterator<Item = &&'static BlockFacts> {
        load_table().blocks.values()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&&'static str, &&'static BlockFacts)> {
        load_table().blocks.iter()
    }
}

/// Drop-in replacement for `phf::Map<&'static str, &'static [&'static str]>`.
pub struct BlockTagMap;

impl BlockTagMap {
    pub fn get<K: AsRef<str> + ?Sized>(&self, key: &K) -> Option<&&'static [&'static str]> {
        load_table().tags.get(key.as_ref())
    }

    pub fn contains_key<K: AsRef<str> + ?Sized>(&self, key: &K) -> bool {
        load_table().tags.contains_key(key.as_ref())
    }

    pub fn len(&self) -> usize {
        load_table().tags.len()
    }

    pub fn is_empty(&self) -> bool {
        load_table().tags.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &&'static str> {
        load_table().tags.keys()
    }

    pub fn values(&self) -> impl Iterator<Item = &&'static [&'static str]> {
        load_table().tags.values()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&&'static str, &&'static [&'static str])> {
        load_table().tags.iter()
    }
}

pub static BLOCKS: BlockMap = BlockMap;
pub static BLOCK_TAGS: BlockTagMap = BlockTagMap;

impl BlockFacts {
    pub fn closest_to_color(target_rgb: [u8; 3]) -> Option<&'static Self> {
        let target_oklab = rgb_to_oklab(target_rgb);
        let mut best_block = None;
        let mut best_distance = f32::INFINITY;
        for block in crate::blockpedia::all_blocks() {
            if let Some(ref color) = block.extras.color {
                let distance = oklab_distance(target_oklab, color.oklab);
                if distance < best_distance {
                    best_distance = distance;
                    best_block = Some(block);
                }
            }
        }
        best_block
    }

    pub fn blocks_in_color_range(center_rgb: [u8; 3], max_distance: f32) -> Vec<&'static Self> {
        let center_oklab = rgb_to_oklab(center_rgb);
        let mut result = Vec::new();
        for block in crate::blockpedia::all_blocks() {
            if let Some(ref color) = block.extras.color {
                let distance = oklab_distance(center_oklab, color.oklab);
                if distance <= max_distance {
                    result.push(block);
                }
            }
        }
        result
    }
}
