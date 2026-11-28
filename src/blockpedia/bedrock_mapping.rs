//! Lazy compact loader for the embedded Java <-> Bedrock blockstate mappings.
//!
//! `build.rs` packs `data/blockpedia/geyser_mappings.json.gz` into a ~50 KB
//! raw-deflated columnar binary blob (`bedrock_mappings.bin.z`, down from ~5.7 MB
//! of static PHF tables & string literals). Both `BEDROCK_J2B_MAP` and
//! `BEDROCK_B2J_MAP` are reconstructed losslessly on first access inside a
//! single `OnceLock` arena; callers that never touch `.mcstructure` pay zero
//! CPU and zero heap at runtime.

use flate2::read::DeflateDecoder;
use rustc_hash::FxHashMap;
use std::io::Read;
use std::sync::OnceLock;

static BEDROCK_BLOB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bedrock_mappings.bin.z"));

struct BedrockTables {
    j2b: FxHashMap<&'static str, &'static str>,
    b2j: FxHashMap<&'static str, &'static str>,
}

static TABLES: OnceLock<BedrockTables> = OnceLock::new();

pub(crate) fn inflate_raw(blob: &[u8]) -> Vec<u8> {
    let mut dec = DeflateDecoder::new(blob);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)
        .expect("embedded deflate blob is valid");
    out
}

pub(crate) struct BinReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(crate) fn read_u8(&mut self) -> u8 {
        let v = self.buf[self.pos];
        self.pos += 1;
        v
    }

    pub(crate) fn read_u16(&mut self) -> u16 {
        let v = u16::from_le_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        v
    }

    pub(crate) fn read_u32(&mut self) -> u32 {
        let v = u32::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ]);
        self.pos += 4;
        v
    }

    #[cfg(feature = "legacy-upgrade")]
    pub(crate) fn read_i32(&mut self) -> i32 {
        let v = i32::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ]);
        self.pos += 4;
        v
    }

    /// Read a string pool encoded by `build.rs::StringPool::write_to`.
    /// Leaks a single contiguous arena so every string is `&'static str`.
    pub(crate) fn read_string_pool_static(&mut self) -> Vec<&'static str> {
        let count = self.read_u16() as usize;
        let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(count);
        let mut arena = String::with_capacity(count * 20);
        for _ in 0..count {
            let hdr = self.read_u8();
            let mc_prefix = (hdr & 0x80) != 0;
            let len_low = (hdr & 0x7F) as usize;
            let len = if len_low == 0x7F {
                self.read_u16() as usize
            } else {
                len_low
            };
            let start = arena.len();
            if mc_prefix {
                arena.push_str("minecraft:");
            }
            let s = std::str::from_utf8(&self.buf[self.pos..self.pos + len])
                .expect("valid UTF-8 in string pool");
            self.pos += len;
            arena.push_str(s);
            ranges.push((start, arena.len()));
        }
        let leaked: &'static str = Box::leak(arena.into_boxed_str());
        ranges
            .into_iter()
            .map(|(s, e)| &leaked[s..e])
            .collect()
    }
}

fn load_tables() -> &'static BedrockTables {
    TABLES.get_or_init(|| {
        let raw = inflate_raw(BEDROCK_BLOB);
        let mut r = BinReader::new(&raw);

        let names = r.read_string_pool_static();
        let kvs = r.read_string_pool_static();

        // Decode unique bedrock states (columnar)
        let b_count = r.read_u16() as usize;
        let mut b_name_ids = Vec::with_capacity(b_count);
        let mut prev = 0u16;
        for _ in 0..b_count {
            prev = prev.wrapping_add(r.read_u16());
            b_name_ids.push(prev);
        }
        let mut b_prop_lens = Vec::with_capacity(b_count);
        for _ in 0..b_count {
            b_prop_lens.push(r.read_u8() as usize);
        }

        // Materialize all unique bedrock state strings into one contiguous leaked arena
        let mut arena = String::with_capacity(5 * 1024 * 1024);
        let mut b_ranges: Vec<(usize, usize)> = Vec::with_capacity(b_count);
        for i in 0..b_count {
            let start = arena.len();
            arena.push_str(names[b_name_ids[i] as usize]);
            arena.push('[');
            let nprops = b_prop_lens[i];
            for p in 0..nprops {
                if p > 0 {
                    arena.push(',');
                }
                let kvid = r.read_u16() as usize;
                arena.push_str(kvs[kvid]);
            }
            arena.push(']');
            b_ranges.push((start, arena.len()));
        }

        // Decode Java->Bedrock entries (columnar)
        let j_count = r.read_u32() as usize;
        let mut j_name_ids = Vec::with_capacity(j_count);
        let mut prev_j = 0u16;
        for _ in 0..j_count {
            prev_j = prev_j.wrapping_add(r.read_u16());
            j_name_ids.push(prev_j);
        }
        let mut j_prop_lens = Vec::with_capacity(j_count);
        for _ in 0..j_count {
            j_prop_lens.push(r.read_u8() as usize);
        }

        let mut j_ranges: Vec<(usize, usize)> = Vec::with_capacity(j_count);
        for i in 0..j_count {
            let start = arena.len();
            arena.push_str(names[j_name_ids[i] as usize]);
            arena.push('[');
            let nprops = j_prop_lens[i];
            for p in 0..nprops {
                if p > 0 {
                    arena.push(',');
                }
                let kvid = r.read_u16() as usize;
                arena.push_str(kvs[kvid]);
            }
            arena.push(']');
            j_ranges.push((start, arena.len()));
        }

        let mut j_targets = Vec::with_capacity(j_count);
        let mut prev_b = 0u16;
        for _ in 0..j_count {
            prev_b = prev_b.wrapping_add(r.read_u16());
            j_targets.push(prev_b as usize);
        }

        let leaked: &'static str = Box::leak(arena.into_boxed_str());
        let b_strs: Vec<&'static str> = b_ranges
            .into_iter()
            .map(|(s, e)| &leaked[s..e])
            .collect();

        let mut j2b: FxHashMap<&'static str, &'static str> =
            FxHashMap::with_capacity_and_hasher(j_count, Default::default());
        let mut b2j: FxHashMap<&'static str, &'static str> =
            FxHashMap::with_capacity_and_hasher(b_count, Default::default());

        for i in 0..j_count {
            let (js, je) = j_ranges[i];
            let jstr = &leaked[js..je];
            let bstr = b_strs[j_targets[i]];
            j2b.insert(jstr, bstr);
            b2j.entry(bstr).or_insert(jstr);
        }

        BedrockTables { j2b, b2j }
    })
}

/// Drop-in replacement for `phf::Map<&'static str, &'static str>` backed by
/// the lazily decoded `BEDROCK_BLOB`.
pub struct LazyBedrockMap {
    is_j2b: bool,
}

impl LazyBedrockMap {
    #[inline]
    fn inner(&self) -> &'static FxHashMap<&'static str, &'static str> {
        let t = load_tables();
        if self.is_j2b {
            &t.j2b
        } else {
            &t.b2j
        }
    }

    pub fn get<K: AsRef<str> + ?Sized>(&self, key: &K) -> Option<&&'static str> {
        self.inner().get(key.as_ref())
    }

    pub fn contains_key<K: AsRef<str> + ?Sized>(&self, key: &K) -> bool {
        self.inner().contains_key(key.as_ref())
    }

    pub fn len(&self) -> usize {
        self.inner().len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner().is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &&'static str> {
        self.inner().keys()
    }

    pub fn values(&self) -> impl Iterator<Item = &&'static str> {
        self.inner().values()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&&'static str, &&'static str)> {
        self.inner().iter()
    }
}

pub static BEDROCK_J2B_MAP: LazyBedrockMap = LazyBedrockMap { is_j2b: true };
pub static BEDROCK_B2J_MAP: LazyBedrockMap = LazyBedrockMap { is_j2b: false };

/// Dynamic blockstate mapping from GeyserMC mappings.
/// Format: "minecraft:block_id[prop1=val1,prop2=val2]" -> "minecraft:bedrock_id[prop1=val1,prop2=val2]"
pub struct BedrockBlockStateMapper;

impl BedrockBlockStateMapper {
    /// Convert a Java blockstate string to Bedrock blockstate string using the mapping
    pub fn java_to_bedrock(blockstate_str: &str) -> Option<&'static str> {
        let normalized = Self::normalize_blockstate(blockstate_str);
        BEDROCK_J2B_MAP.get(normalized.as_str()).copied()
    }

    /// Convert a Bedrock blockstate string to Java blockstate string using the mapping
    pub fn bedrock_to_java(blockstate_str: &str) -> Option<&'static str> {
        let normalized = Self::normalize_blockstate(blockstate_str);
        BEDROCK_B2J_MAP.get(normalized.as_str()).copied()
    }

    /// Normalize a blockstate string by sorting properties alphabetically
    /// This ensures consistent matching regardless of property order
    fn normalize_blockstate(blockstate: &str) -> String {
        if let Some(bracket_pos) = blockstate.find('[') {
            let block_id = &blockstate[..bracket_pos];
            let props_str = &blockstate[bracket_pos + 1..];

            if props_str.ends_with(']') {
                let props_str = &props_str[..props_str.len() - 1];
                if props_str.is_empty() {
                    return format!("{}[]", block_id);
                }

                let mut props: Vec<&str> = props_str.split(',').collect();
                props.sort_unstable();
                format!("{}[{}]", block_id, props.join(","))
            } else {
                blockstate.to_string()
            }
        } else {
            format!("{}[]", blockstate)
        }
    }
}
