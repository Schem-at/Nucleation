use quartz_nbt::{self, NbtCompound, NbtTag};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
// use std::io::{Error, ErrorKind, Read, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endian {
    Big,
    Little,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum NbtValue {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List(Vec<NbtValue>),
    Compound(NbtMap),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NbtMap(HashMap<String, NbtValue>);

/// Canonicalize compound keys recursively without copying array payloads or
/// changing list order. Quartz preserves insertion order, so sorting the
/// completed export tree makes bytes independent of HashMap iteration order.
pub(crate) fn canonicalize_compound(compound: &mut NbtCompound) {
    compound.inner_mut().sort_keys();
    for value in compound.inner_mut().values_mut() {
        canonicalize_tag(value);
    }
}

fn canonicalize_tag(tag: &mut NbtTag) {
    match tag {
        NbtTag::Compound(compound) => canonicalize_compound(compound),
        NbtTag::List(list) => {
            for value in list.inner_mut() {
                canonicalize_tag(value);
            }
        }
        _ => {}
    }
}

impl Default for NbtMap {
    fn default() -> Self {
        Self::new()
    }
}

impl NbtMap {
    pub fn new() -> Self {
        NbtMap(HashMap::new())
    }

    pub fn insert(&mut self, key: String, value: NbtValue) -> Option<NbtValue> {
        self.0.insert(key, value)
    }

    pub fn get(&self, key: &str) -> Option<&NbtValue> {
        self.0.get(key)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut NbtValue> {
        self.0.get_mut(key)
    }

    pub fn remove(&mut self, key: &str) -> Option<NbtValue> {
        self.0.remove(key)
    }

    pub fn iter(&self) -> std::collections::hash_map::Iter<'_, String, NbtValue> {
        self.0.iter()
    }

    pub fn iter_mut(&mut self) -> std::collections::hash_map::IterMut<'_, String, NbtValue> {
        self.0.iter_mut()
    }

    pub fn from_quartz_nbt(compound: &NbtCompound) -> Self {
        let mut map = NbtMap::new();
        for (key, value) in compound.inner().iter() {
            let nbt_value = NbtValue::from_quartz_nbt(value);
            map.insert(key.clone(), nbt_value);
        }
        map
    }

    pub fn to_quartz_nbt(&self) -> NbtCompound {
        let mut compound = NbtCompound::new();
        for (key, value) in self.sorted_entries() {
            compound.insert(key, value.to_quartz_nbt());
        }
        compound
    }

    /// Consuming [`Self::to_quartz_nbt`]: moves strings and arrays into the
    /// quartz tree instead of cloning them.
    pub fn into_quartz_nbt(self) -> NbtCompound {
        let mut entries: Vec<(String, NbtValue)> = self.0.into_iter().collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut compound = NbtCompound::new();
        for (key, value) in entries {
            compound.insert(key, value.into_quartz_nbt());
        }
        compound
    }

    fn sorted_entries(&self) -> Vec<(&String, &NbtValue)> {
        let mut entries: Vec<_> = self.iter().collect();
        entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
        entries
    }

    pub fn inner(&self) -> &HashMap<String, NbtValue> {
        &self.0
    }
}

impl IntoIterator for NbtMap {
    type Item = (String, NbtValue);
    type IntoIter = std::collections::hash_map::IntoIter<String, NbtValue>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a NbtMap {
    type Item = (&'a String, &'a NbtValue);
    type IntoIter = std::collections::hash_map::Iter<'a, String, NbtValue>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<'a> IntoIterator for &'a mut NbtMap {
    type Item = (&'a String, &'a mut NbtValue);
    type IntoIter = std::collections::hash_map::IterMut<'a, String, NbtValue>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter_mut()
    }
}

// Conversion functions
impl NbtValue {
    pub fn from_quartz_nbt(tag: &NbtTag) -> Self {
        match tag {
            NbtTag::Byte(v) => NbtValue::Byte(*v),
            NbtTag::Short(v) => NbtValue::Short(*v),
            NbtTag::Int(v) => NbtValue::Int(*v),
            NbtTag::Long(v) => NbtValue::Long(*v),
            NbtTag::Float(v) => NbtValue::Float(*v),
            NbtTag::Double(v) => NbtValue::Double(*v),
            NbtTag::ByteArray(v) => NbtValue::ByteArray(v.clone()),
            NbtTag::String(v) => NbtValue::String(v.clone()),
            NbtTag::List(v) => NbtValue::List(v.iter().map(NbtValue::from_quartz_nbt).collect()),
            NbtTag::Compound(v) => NbtValue::Compound(NbtMap::from_quartz_nbt(v)),
            NbtTag::IntArray(v) => NbtValue::IntArray(v.clone()),
            NbtTag::LongArray(v) => NbtValue::LongArray(v.clone()),
        }
    }

    pub fn to_quartz_nbt(&self) -> NbtTag {
        match self {
            NbtValue::Byte(v) => NbtTag::Byte(*v),
            NbtValue::Short(v) => NbtTag::Short(*v),
            NbtValue::Int(v) => NbtTag::Int(*v),
            NbtValue::Long(v) => NbtTag::Long(*v),
            NbtValue::Float(v) => NbtTag::Float(*v),
            NbtValue::Double(v) => NbtTag::Double(*v),
            NbtValue::ByteArray(v) => NbtTag::ByteArray(v.clone()),
            NbtValue::String(v) => NbtTag::String(v.clone()),
            NbtValue::List(v) => NbtTag::List(quartz_nbt::NbtList::from(
                v.iter().map(|x| x.to_quartz_nbt()).collect::<Vec<_>>(),
            )),
            NbtValue::Compound(v) => NbtTag::Compound(v.to_quartz_nbt()),
            NbtValue::IntArray(v) => NbtTag::IntArray(v.clone()),
            NbtValue::LongArray(v) => NbtTag::LongArray(v.clone()),
        }
    }

    /// Consuming [`Self::to_quartz_nbt`]: moves strings and arrays.
    pub fn into_quartz_nbt(self) -> NbtTag {
        match self {
            NbtValue::Byte(v) => NbtTag::Byte(v),
            NbtValue::Short(v) => NbtTag::Short(v),
            NbtValue::Int(v) => NbtTag::Int(v),
            NbtValue::Long(v) => NbtTag::Long(v),
            NbtValue::Float(v) => NbtTag::Float(v),
            NbtValue::Double(v) => NbtTag::Double(v),
            NbtValue::ByteArray(v) => NbtTag::ByteArray(v),
            NbtValue::String(v) => NbtTag::String(v),
            NbtValue::List(v) => NbtTag::List(quartz_nbt::NbtList::from(
                v.into_iter()
                    .map(NbtValue::into_quartz_nbt)
                    .collect::<Vec<_>>(),
            )),
            NbtValue::Compound(v) => NbtTag::Compound(v.into_quartz_nbt()),
            NbtValue::IntArray(v) => NbtTag::IntArray(v),
            NbtValue::LongArray(v) => NbtTag::LongArray(v),
        }
    }

    pub fn as_string(&self) -> Option<&String> {
        if let NbtValue::String(s) = self {
            Some(s)
        } else {
            None
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            NbtValue::Byte(v) => Some(*v as i32),
            NbtValue::Short(v) => Some(*v as i32),
            NbtValue::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            NbtValue::Float(v) => Some(*v as f64),
            NbtValue::Double(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_compound(&self) -> Option<&NbtMap> {
        if let NbtValue::Compound(map) = self {
            Some(map)
        } else {
            None
        }
    }

    pub fn as_int_array(&self) -> Option<&Vec<i32>> {
        if let NbtValue::IntArray(arr) = self {
            Some(arr)
        } else {
            None
        }
    }

    /// Converts item NBT from legacy format (Count: Byte) to modern format (count: Int)
    pub fn to_modern_item_format(&self) -> NbtValue {
        match self {
            NbtValue::Compound(map) => {
                let mut new_map = NbtMap::new();
                for (key, value) in map.iter() {
                    if key == "Count" {
                        if let NbtValue::Byte(b) = value {
                            new_map.insert("count".to_string(), NbtValue::Int(*b as i32));
                        } else {
                            new_map.insert(key.clone(), value.to_modern_item_format());
                        }
                    } else {
                        new_map.insert(key.clone(), value.to_modern_item_format());
                    }
                }
                NbtValue::Compound(new_map)
            }
            NbtValue::List(list) => {
                NbtValue::List(list.iter().map(|v| v.to_modern_item_format()).collect())
            }
            _ => self.clone(),
        }
    }

    /// Converts item NBT from modern format (count: Int) to legacy format (Count: Byte)
    pub fn to_legacy_item_format(&self) -> NbtValue {
        match self {
            NbtValue::Compound(map) => {
                let mut new_map = NbtMap::new();
                for (key, value) in map.iter() {
                    if key == "count" {
                        if let NbtValue::Int(i) = value {
                            new_map.insert("Count".to_string(), NbtValue::Byte(*i as i8));
                        } else {
                            new_map.insert(key.clone(), value.to_legacy_item_format());
                        }
                    } else {
                        new_map.insert(key.clone(), value.to_legacy_item_format());
                    }
                }
                NbtValue::Compound(new_map)
            }
            NbtValue::List(list) => {
                NbtValue::List(list.iter().map(|v| v.to_legacy_item_format()).collect())
            }
            _ => self.clone(),
        }
    }
}

// --- IO Logic ---

pub mod io {
    use super::*;
    use std::io::{Error, ErrorKind, Read, Result as IoResult, Write};

    fn read_u8<R: Read>(r: &mut R) -> IoResult<u8> {
        let mut buf = [0; 1];
        r.read_exact(&mut buf)?;
        Ok(buf[0])
    }

    fn read_i16<R: Read>(r: &mut R, endian: Endian) -> IoResult<i16> {
        let mut buf = [0; 2];
        r.read_exact(&mut buf)?;
        match endian {
            Endian::Big => Ok(i16::from_be_bytes(buf)),
            Endian::Little => Ok(i16::from_le_bytes(buf)),
        }
    }

    fn read_i32<R: Read>(r: &mut R, endian: Endian) -> IoResult<i32> {
        let mut buf = [0; 4];
        r.read_exact(&mut buf)?;
        match endian {
            Endian::Big => Ok(i32::from_be_bytes(buf)),
            Endian::Little => Ok(i32::from_le_bytes(buf)),
        }
    }

    fn read_i64<R: Read>(r: &mut R, endian: Endian) -> IoResult<i64> {
        let mut buf = [0; 8];
        r.read_exact(&mut buf)?;
        match endian {
            Endian::Big => Ok(i64::from_be_bytes(buf)),
            Endian::Little => Ok(i64::from_le_bytes(buf)),
        }
    }

    fn read_f32<R: Read>(r: &mut R, endian: Endian) -> IoResult<f32> {
        let mut buf = [0; 4];
        r.read_exact(&mut buf)?;
        match endian {
            Endian::Big => Ok(f32::from_be_bytes(buf)),
            Endian::Little => Ok(f32::from_le_bytes(buf)),
        }
    }

    fn read_f64<R: Read>(r: &mut R, endian: Endian) -> IoResult<f64> {
        let mut buf = [0; 8];
        r.read_exact(&mut buf)?;
        match endian {
            Endian::Big => Ok(f64::from_be_bytes(buf)),
            Endian::Little => Ok(f64::from_le_bytes(buf)),
        }
    }

    #[derive(Clone, Copy, Debug)]
    pub struct NbtReadLimits {
        pub max_depth: usize,
        pub max_string_bytes: usize,
        pub max_collection_items: usize,
        pub max_nodes: usize,
    }

    impl Default for NbtReadLimits {
        fn default() -> Self {
            Self {
                max_depth: 64,
                max_string_bytes: 1 << 20,
                max_collection_items: 16_777_216,
                max_nodes: 32_000_000,
            }
        }
    }

    struct ReadBudget {
        limits: NbtReadLimits,
        nodes: usize,
    }

    impl ReadBudget {
        fn node(&mut self, depth: usize) -> IoResult<()> {
            if depth > self.limits.max_depth {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "NBT depth limit exceeded",
                ));
            }
            self.nodes = self
                .nodes
                .checked_add(1)
                .ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT node count overflow"))?;
            if self.nodes > self.limits.max_nodes {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "NBT node limit exceeded",
                ));
            }
            Ok(())
        }

        /// [`Self::node`] for `count` childless siblings.
        fn leaves(&mut self, count: usize, depth: usize) -> IoResult<()> {
            if count > 0 {
                self.nodes = self.nodes.saturating_add(count - 1);
                self.node(depth)?;
            }
            Ok(())
        }

        fn collection_len(&self, value: i32) -> IoResult<usize> {
            let value = usize::try_from(value).map_err(|_| {
                Error::new(ErrorKind::InvalidData, "negative NBT collection length")
            })?;
            if value > self.limits.max_collection_items {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "NBT collection limit exceeded",
                ));
            }
            Ok(value)
        }
    }

    fn read_string<R: Read>(r: &mut R, endian: Endian, budget: &ReadBudget) -> IoResult<String> {
        let raw = read_i16(r, endian)?;
        let len = u16::from_ne_bytes(raw.to_ne_bytes()) as usize;
        if len > budget.limits.max_string_bytes {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "NBT string limit exceeded",
            ));
        }
        let mut buf = Vec::new();
        buf.try_reserve_exact(len)
            .map_err(|error| Error::other(error.to_string()))?;
        buf.resize(len, 0);
        r.read_exact(&mut buf)?;
        match String::from_utf8(buf) {
            Ok(value) => Ok(value),
            // Java NBT uses modified UTF-8: supplementary characters are
            // encoded as UTF-16 surrogate pairs and NUL as C0 80. Retain the
            // UTF-8 fast path for existing files written by non-Java tools.
            // Bedrock's little-endian NBT continues to require plain UTF-8.
            Err(error) if endian == Endian::Big => cesu8::from_java_cesu8(error.as_bytes())
                .map(|value| value.into_owned())
                .map_err(|error| Error::new(ErrorKind::InvalidData, error)),
            Err(error) => Err(Error::new(ErrorKind::InvalidData, error)),
        }
    }

    /// Read `len` elements of `width` bytes in one `read_exact`.
    fn read_array_bytes<R: Read>(r: &mut R, len: usize, width: usize) -> IoResult<Vec<u8>> {
        let bytes = len
            .checked_mul(width)
            .ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT array size overflow"))?;
        let mut buf = Vec::new();
        buf.try_reserve_exact(bytes)
            .map_err(|error| Error::other(error.to_string()))?;
        buf.resize(bytes, 0);
        r.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn read_payload<R: Read>(
        r: &mut R,
        type_id: u8,
        endian: Endian,
        depth: usize,
        budget: &mut ReadBudget,
    ) -> IoResult<NbtValue> {
        budget.node(depth)?;
        match type_id {
            1 => Ok(NbtValue::Byte(read_u8(r)? as i8)),
            2 => Ok(NbtValue::Short(read_i16(r, endian)?)),
            3 => Ok(NbtValue::Int(read_i32(r, endian)?)),
            4 => Ok(NbtValue::Long(read_i64(r, endian)?)),
            5 => Ok(NbtValue::Float(read_f32(r, endian)?)),
            6 => Ok(NbtValue::Double(read_f64(r, endian)?)),
            7 => {
                // ByteArray
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let mut buf = Vec::new();
                buf.try_reserve_exact(len)
                    .map_err(|error| Error::other(error.to_string()))?;
                buf.resize(len, 0u8);
                r.read_exact(&mut buf)?;
                // Same size and alignment: this collect reuses the buffer.
                Ok(NbtValue::ByteArray(buf.into_iter().map(|b| b as i8).collect()))
            }
            8 => Ok(NbtValue::String(read_string(r, endian, budget)?)),
            9 => {
                // List
                let tag_id = read_u8(r)?;
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let mut list = Vec::new();
                list.try_reserve_exact(len)
                    .map_err(|error| Error::other(error.to_string()))?;
                for _ in 0..len {
                    list.push(read_payload(r, tag_id, endian, depth + 1, budget)?);
                }
                Ok(NbtValue::List(list))
            }
            10 => {
                // Compound
                let mut map = NbtMap::new();
                loop {
                    let tag_id = read_u8(r)?;
                    if tag_id == 0 {
                        break;
                    }
                    let name = read_string(r, endian, budget)?;
                    let tag = read_payload(r, tag_id, endian, depth + 1, budget)?;
                    map.insert(name, tag);
                }
                Ok(NbtValue::Compound(map))
            }
            11 => {
                // IntArray
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let raw = read_array_bytes(r, len, 4)?;
                Ok(NbtValue::IntArray(
                    raw.as_chunks::<4>()
                        .0
                        .iter()
                        .map(|c| {
                            let b = [c[0], c[1], c[2], c[3]];
                            match endian {
                                Endian::Big => i32::from_be_bytes(b),
                                Endian::Little => i32::from_le_bytes(b),
                            }
                        })
                        .collect(),
                ))
            }
            12 => {
                // LongArray
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let raw = read_array_bytes(r, len, 8)?;
                Ok(NbtValue::LongArray(
                    raw.as_chunks::<8>()
                        .0
                        .iter()
                        .map(|c| {
                            let b = [c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]];
                            match endian {
                                Endian::Big => i64::from_be_bytes(b),
                                Endian::Little => i64::from_le_bytes(b),
                            }
                        })
                        .collect(),
                ))
            }
            _ => Err(Error::new(
                ErrorKind::InvalidData,
                format!("Unknown tag id: {}", type_id),
            )),
        }
    }

    pub fn read_nbt<R: Read>(r: &mut R, endian: Endian) -> IoResult<NbtValue> {
        read_nbt_with_limits(r, endian, NbtReadLimits::default())
    }

    fn skip_exact<R: Read>(r: &mut R, mut bytes: usize) -> IoResult<()> {
        let mut scratch = [0u8; 8192];
        while bytes > 0 {
            let want = bytes.min(scratch.len());
            r.read_exact(&mut scratch[..want])?;
            bytes -= want;
        }
        Ok(())
    }

    fn skip_payload<R: Read>(
        r: &mut R,
        type_id: u8,
        endian: Endian,
        depth: usize,
        budget: &mut ReadBudget,
    ) -> IoResult<()> {
        budget.node(depth)?;
        match type_id {
            1 => skip_exact(r, 1),
            2 => skip_exact(r, 2),
            3 | 5 => skip_exact(r, 4),
            4 | 6 => skip_exact(r, 8),
            7 => {
                let len = budget.collection_len(read_i32(r, endian)?)?;
                skip_exact(r, len)
            }
            8 => {
                let len = read_i16(r, endian)? as u16 as usize;
                if len > budget.limits.max_string_bytes {
                    return Err(Error::new(
                        ErrorKind::InvalidData,
                        "NBT string byte limit exceeded",
                    ));
                }
                skip_exact(r, len)
            }
            9 => {
                let tag_id = read_u8(r)?;
                let len = budget.collection_len(read_i32(r, endian)?)?;
                match tag_id {
                    0 => Ok(()),
                    1 => skip_exact(r, len),
                    2 => skip_exact(r, len.checked_mul(2).ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT list size overflow"))?),
                    3 | 5 => skip_exact(r, len.checked_mul(4).ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT list size overflow"))?),
                    4 | 6 => skip_exact(r, len.checked_mul(8).ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT list size overflow"))?),
                    _ => {
                        for _ in 0..len {
                            skip_payload(r, tag_id, endian, depth + 1, budget)?;
                        }
                        Ok(())
                    }
                }
            }
            10 => loop {
                let tag_id = read_u8(r)?;
                if tag_id == 0 {
                    return Ok(());
                }
                let name_len = read_i16(r, endian)? as u16 as usize;
                if name_len > budget.limits.max_string_bytes {
                    return Err(Error::new(
                        ErrorKind::InvalidData,
                        "NBT string byte limit exceeded",
                    ));
                }
                skip_exact(r, name_len)?;
                skip_payload(r, tag_id, endian, depth + 1, budget)?;
            },
            11 => {
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let bytes = len
                    .checked_mul(4)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT array size overflow"))?;
                skip_exact(r, bytes)
            }
            12 => {
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let bytes = len
                    .checked_mul(8)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT array size overflow"))?;
                skip_exact(r, bytes)
            }
            _ => Err(Error::new(
                ErrorKind::InvalidData,
                format!("Unknown tag id: {}", type_id),
            )),
        }
    }

    fn read_header_payload<R: Read>(
        r: &mut R,
        type_id: u8,
        endian: Endian,
        depth: usize,
        max_compound_depth: usize,
        budget: &mut ReadBudget,
    ) -> IoResult<NbtValue> {
        budget.node(depth)?;
        match type_id {
            1 => Ok(NbtValue::Byte(read_u8(r)? as i8)),
            2 => Ok(NbtValue::Short(read_i16(r, endian)?)),
            3 => Ok(NbtValue::Int(read_i32(r, endian)?)),
            4 => Ok(NbtValue::Long(read_i64(r, endian)?)),
            5 => Ok(NbtValue::Float(read_f32(r, endian)?)),
            6 => Ok(NbtValue::Double(read_f64(r, endian)?)),
            7 => {
                let len = budget.collection_len(read_i32(r, endian)?)?;
                skip_exact(r, len)?;
                Ok(NbtValue::ByteArray(Vec::new()))
            }
            8 => Ok(NbtValue::String(read_string(r, endian, budget)?)),
            9 => {
                let tag_id = read_u8(r)?;
                let len = budget.collection_len(read_i32(r, endian)?)?;
                for _ in 0..len {
                    skip_payload(r, tag_id, endian, depth + 1, budget)?;
                }
                Ok(NbtValue::List(Vec::new()))
            }
            10 => {
                let mut map = NbtMap::new();
                if depth >= max_compound_depth {
                    loop {
                        let tag_id = read_u8(r)?;
                        if tag_id == 0 {
                            break;
                        }
                        let name_len = read_i16(r, endian)? as u16 as usize;
                        if name_len > budget.limits.max_string_bytes {
                            return Err(Error::new(
                                ErrorKind::InvalidData,
                                "NBT string byte limit exceeded",
                            ));
                        }
                        skip_exact(r, name_len)?;
                        skip_payload(r, tag_id, endian, depth + 1, budget)?;
                    }
                    return Ok(NbtValue::Compound(map));
                }
                loop {
                    let tag_id = read_u8(r)?;
                    if tag_id == 0 {
                        break;
                    }
                    let name = read_string(r, endian, budget)?;
                    let tag =
                        read_header_payload(r, tag_id, endian, depth + 1, max_compound_depth, budget)?;
                    map.insert(name, tag);
                }
                Ok(NbtValue::Compound(map))
            }
            11 => {
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let bytes = len
                    .checked_mul(4)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT array size overflow"))?;
                skip_exact(r, bytes)?;
                Ok(NbtValue::IntArray(Vec::new()))
            }
            12 => {
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let bytes = len
                    .checked_mul(8)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidData, "NBT array size overflow"))?;
                skip_exact(r, bytes)?;
                Ok(NbtValue::LongArray(Vec::new()))
            }
            _ => Err(Error::new(
                ErrorKind::InvalidData,
                format!("Unknown tag id: {}", type_id),
            )),
        }
    }

    /// Reads the NBT root compound structure up to `max_compound_depth` while
    /// skipping array and list payloads in O(1) memory — for format detection
    /// without buffering multi-hundred-megabyte block arrays.
    pub fn read_nbt_header_with_limits<R: Read>(
        r: &mut R,
        endian: Endian,
        limits: NbtReadLimits,
        max_compound_depth: usize,
    ) -> IoResult<NbtValue> {
        let tag_id = read_u8(r)?;
        if tag_id != 10 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Root tag must be compound",
            ));
        }
        let mut budget = ReadBudget { limits, nodes: 0 };
        let _name = read_string(r, endian, &budget)?;
        read_header_payload(r, 10, endian, 0, max_compound_depth, &mut budget)
    }

    fn read_payload_skip_large_bytes<R: Read>(
        r: &mut R,
        type_id: u8,
        endian: Endian,
        depth: usize,
        max_inline_bytes: usize,
        skipped_any: &mut bool,
        budget: &mut ReadBudget,
    ) -> IoResult<NbtValue> {
        budget.node(depth)?;
        match type_id {
            7 => {
                let len = budget.collection_len(read_i32(r, endian)?)?;
                if len > max_inline_bytes {
                    skip_exact(r, len)?;
                    *skipped_any = true;
                    Ok(NbtValue::ByteArray(Vec::new()))
                } else {
                    let mut buf = Vec::new();
                    buf.try_reserve_exact(len)
                        .map_err(|error| Error::other(error.to_string()))?;
                    buf.resize(len, 0u8);
                    r.read_exact(&mut buf)?;
                    Ok(NbtValue::ByteArray(
                        buf.into_iter().map(|b| b as i8).collect(),
                    ))
                }
            }
            10 => {
                let mut map = NbtMap::new();
                loop {
                    let tag_id = read_u8(r)?;
                    if tag_id == 0 {
                        break;
                    }
                    let name = read_string(r, endian, budget)?;
                    let tag = read_payload_skip_large_bytes(
                        r,
                        tag_id,
                        endian,
                        depth + 1,
                        max_inline_bytes,
                        skipped_any,
                        budget,
                    )?;
                    map.insert(name, tag);
                }
                Ok(NbtValue::Compound(map))
            }
            9 => {
                let tag_id = read_u8(r)?;
                let len = budget.collection_len(read_i32(r, endian)?)?;
                let mut list = Vec::new();
                list.try_reserve_exact(len)
                    .map_err(|error| Error::other(error.to_string()))?;
                for _ in 0..len {
                    list.push(read_payload_skip_large_bytes(
                        r,
                        tag_id,
                        endian,
                        depth + 1,
                        max_inline_bytes,
                        skipped_any,
                        budget,
                    )?);
                }
                Ok(NbtValue::List(list))
            }
            _ => read_payload(r, type_id, endian, depth, budget),
        }
    }

    /// Reads an NBT tree like [`read_nbt_with_limits`], except any `ByteArray`
    /// larger than `max_inline_bytes` is skipped without allocation (replaced
    /// with an empty `Vec<i8>`) and `skipped_any` is returned as `true`.
    pub fn read_nbt_skip_large_byte_arrays<R: Read>(
        r: &mut R,
        endian: Endian,
        limits: NbtReadLimits,
        max_inline_bytes: usize,
    ) -> IoResult<(NbtValue, bool)> {
        let tag_id = read_u8(r)?;
        if tag_id != 10 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Root tag must be compound",
            ));
        }
        let mut budget = ReadBudget { limits, nodes: 0 };
        let _name = read_string(r, endian, &budget)?;
        let mut skipped_any = false;
        let val = read_payload_skip_large_bytes(
            r,
            10,
            endian,
            0,
            max_inline_bytes,
            &mut skipped_any,
            &mut budget,
        )?;
        Ok((val, skipped_any))
    }

    fn seek_byte_array_in_compound<R: Read>(
        r: &mut R,
        endian: Endian,
        depth: usize,
        path: &mut Vec<String>,
        targets: &[&[&str]],
        budget: &mut ReadBudget,
    ) -> IoResult<Option<usize>> {
        budget.node(depth)?;
        loop {
            let tag_id = read_u8(r)?;
            if tag_id == 0 {
                return Ok(None);
            }
            let name = read_string(r, endian, budget)?;
            path.push(name);
            let is_exact_target = tag_id == 7
                && targets.iter().any(|t| {
                    t.len() == path.len()
                        && t.iter().zip(path.iter()).all(|(a, b)| *a == b.as_str())
                });
            if is_exact_target {
                let len = budget.collection_len(read_i32(r, endian)?)?;
                path.pop();
                return Ok(Some(len));
            }
            let is_prefix = tag_id == 10
                && targets.iter().any(|t| {
                    t.len() > path.len()
                        && t.iter().zip(path.iter()).all(|(a, b)| *a == b.as_str())
                });
            if is_prefix {
                if let Some(len) =
                    seek_byte_array_in_compound(r, endian, depth + 1, path, targets, budget)?
                {
                    path.pop();
                    return Ok(Some(len));
                }
            } else {
                skip_payload(r, tag_id, endian, depth + 1, budget)?;
            }
            path.pop();
        }
    }

    /// Streams an NBT file without allocating large payloads until it reaches a
    /// `ByteArray` matching one of `targets`, returning its byte length with `r`
    /// positioned at the first byte of the array payload.
    pub fn seek_nbt_byte_array_by_path<R: Read>(
        r: &mut R,
        endian: Endian,
        limits: NbtReadLimits,
        targets: &[&[&str]],
    ) -> IoResult<usize> {
        let tag_id = read_u8(r)?;
        if tag_id != 10 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Root tag must be compound",
            ));
        }
        let mut budget = ReadBudget { limits, nodes: 0 };
        let _name = read_string(r, endian, &budget)?;
        let mut path = Vec::new();
        seek_byte_array_in_compound(r, endian, 0, &mut path, targets, &mut budget)?.ok_or_else(
            || Error::new(ErrorKind::InvalidData, "Missing target ByteArray in NBT"),
        )
    }

    pub fn read_nbt_with_limits<R: Read>(
        r: &mut R,
        endian: Endian,
        limits: NbtReadLimits,
    ) -> IoResult<NbtValue> {
        let tag_id = read_u8(r)?;
        if tag_id != 10 {
            // Must be compound
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Root tag must be compound",
            ));
        }
        let mut budget = ReadBudget { limits, nodes: 0 };
        let _name = read_string(r, endian, &budget)?; // Root name
        read_payload(r, 10, endian, 0, &mut budget)
    }

    /// A list whose elements have not been read yet, for callers that take huge
    /// lists straight into their own storage. See [`read_nbt_streaming_list`].
    pub(crate) struct ListStream<'a, R> {
        reader: &'a mut R,
        endian: Endian,
        budget: &'a mut ReadBudget,
        /// Depth of the elements.
        depth: usize,
        /// Tag id of the elements.
        tag: u8,
        len: usize,
    }

    /// One field of a compound, see [`ListStream::compounds`].
    pub(crate) struct FieldStream<'a, R> {
        reader: &'a mut R,
        endian: Endian,
        budget: &'a mut ReadBudget,
        depth: usize,
        tag: u8,
    }

    impl<R: Read> ListStream<'_, R> {
        fn ints(&mut self) -> IoResult<Vec<i32>> {
            self.budget.leaves(self.len, self.depth)?;
            let raw = read_array_bytes(self.reader, self.len, 4)?;
            let decode = match self.endian {
                Endian::Big => i32::from_be_bytes,
                Endian::Little => i32::from_le_bytes,
            };
            Ok(raw.as_chunks::<4>().0.iter().map(|&c| decode(c)).collect())
        }

        /// The int lists among the elements. Lists of anything else come out
        /// empty; elements that are not lists are left out.
        pub fn int_lists(mut self) -> IoResult<Vec<Vec<i32>>> {
            let mut lists = Vec::new();
            for _ in 0..self.len {
                if self.tag != 9 {
                    skip_payload(self.reader, self.tag, self.endian, self.depth, self.budget)?;
                    continue;
                }
                let mut inner = open_list(&mut self.reader, self.endian, self.depth, self.budget)?;
                lists.push(if inner.tag == 3 {
                    inner.ints()?
                } else {
                    inner.skip()?;
                    Vec::new()
                });
            }
            Ok(lists)
        }

        fn skip(self) -> IoResult<()> {
            for _ in 0..self.len {
                skip_payload(self.reader, self.tag, self.endian, self.depth, self.budget)?;
            }
            Ok(())
        }

        /// Read each element as a compound: `field(item, key, stream)` is
        /// called for its fields and must consume each, `end(item)` after its
        /// last. Fails if the elements are not compounds.
        pub fn compounds<T: Default>(
            self,
            mut field: impl FnMut(&mut T, &[u8], FieldStream<'_, R>) -> IoResult<()>,
            mut end: impl FnMut(T) -> IoResult<()>,
        ) -> IoResult<()> {
            if self.len > 0 && self.tag != 10 {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    "list elements must be compounds",
                ));
            }
            let mut key = Vec::new();
            for _ in 0..self.len {
                self.budget.node(self.depth)?;
                let mut item = T::default();
                loop {
                    let tag = read_u8(self.reader)?;
                    if tag == 0 {
                        break;
                    }
                    let len = read_i16(self.reader, self.endian)? as u16 as usize;
                    if len > self.budget.limits.max_string_bytes {
                        return Err(Error::new(
                            ErrorKind::InvalidData,
                            "NBT string limit exceeded",
                        ));
                    }
                    key.resize(len, 0);
                    self.reader.read_exact(&mut key)?;
                    let stream = FieldStream {
                        reader: &mut *self.reader,
                        endian: self.endian,
                        budget: &mut *self.budget,
                        depth: self.depth + 1,
                        tag,
                    };
                    field(&mut item, &key, stream)?;
                }
                end(item)?;
            }
            Ok(())
        }
    }

    impl<R: Read> FieldStream<'_, R> {
        pub fn skip(self) -> IoResult<()> {
            skip_payload(self.reader, self.tag, self.endian, self.depth, self.budget)
        }

        pub fn value(self) -> IoResult<NbtValue> {
            read_payload(self.reader, self.tag, self.endian, self.depth, self.budget)
        }

        /// An int; None (and skipped) if the field is something else.
        pub fn int(self) -> IoResult<Option<i32>> {
            if self.tag != 3 {
                return self.skip().map(|()| None);
            }
            self.budget.node(self.depth)?;
            read_i32(self.reader, self.endian).map(Some)
        }

        /// A list of three ints; None (and skipped) if the field is not one.
        pub fn int3(self) -> IoResult<Option<[i32; 3]>> {
            if self.tag != 9 {
                return self.skip().map(|()| None);
            }
            let list = open_list(self.reader, self.endian, self.depth, self.budget)?;
            if (list.tag, list.len) != (3, 3) {
                return list.skip().map(|()| None);
            }
            list.budget.leaves(3, list.depth)?;
            let mut out = [0; 3];
            for v in &mut out {
                *v = read_i32(list.reader, list.endian)?;
            }
            Ok(Some(out))
        }
    }

    /// Read a list's header; `depth` is the list's own.
    fn open_list<'a, R: Read>(
        reader: &'a mut R,
        endian: Endian,
        depth: usize,
        budget: &'a mut ReadBudget,
    ) -> IoResult<ListStream<'a, R>> {
        budget.node(depth)?;
        let tag = read_u8(reader)?;
        let len = budget.collection_len(read_i32(reader, endian)?)?;
        Ok(ListStream {
            reader,
            endian,
            budget,
            depth: depth + 1,
            tag,
            len,
        })
    }

    /// Reads an NBT tree like [`read_nbt_with_limits`], except that the list at
    /// `path` (keys from the root) goes to `take`, which must consume it, and is
    /// left out of the tree.
    pub(crate) fn read_nbt_streaming_list<R: Read>(
        r: &mut R,
        endian: Endian,
        limits: NbtReadLimits,
        path: &[&str],
        mut take: impl FnMut(ListStream<'_, R>) -> IoResult<()>,
    ) -> IoResult<NbtMap> {
        fn compound<R: Read>(
            r: &mut R,
            endian: Endian,
            depth: usize,
            path: &[&str],
            budget: &mut ReadBudget,
            take: &mut dyn FnMut(ListStream<'_, R>) -> IoResult<()>,
        ) -> IoResult<NbtMap> {
            budget.node(depth)?;
            let mut map = NbtMap::new();
            loop {
                let tag = read_u8(r)?;
                if tag == 0 {
                    return Ok(map);
                }
                let name = read_string(r, endian, budget)?;
                let value = match path {
                    [last] if tag == 9 && name == *last => {
                        take(open_list(r, endian, depth + 1, budget)?)?;
                        continue;
                    }
                    [first, rest @ ..] if !rest.is_empty() && tag == 10 && name == *first => {
                        NbtValue::Compound(compound(r, endian, depth + 1, rest, budget, take)?)
                    }
                    _ => read_payload(r, tag, endian, depth + 1, budget)?,
                };
                map.insert(name, value);
            }
        }

        if read_u8(r)? != 10 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Root tag must be compound",
            ));
        }
        let mut budget = ReadBudget { limits, nodes: 0 };
        let _name = read_string(r, endian, &budget)?;
        compound(r, endian, 0, path, &mut budget, &mut take)
    }

    fn write_u8<W: Write>(w: &mut W, v: u8) -> IoResult<()> {
        w.write_all(&[v])
    }

    fn write_i16<W: Write>(w: &mut W, v: i16, endian: Endian) -> IoResult<()> {
        match endian {
            Endian::Big => w.write_all(&v.to_be_bytes()),
            Endian::Little => w.write_all(&v.to_le_bytes()),
        }
    }

    fn write_i32<W: Write>(w: &mut W, v: i32, endian: Endian) -> IoResult<()> {
        match endian {
            Endian::Big => w.write_all(&v.to_be_bytes()),
            Endian::Little => w.write_all(&v.to_le_bytes()),
        }
    }

    fn write_i64<W: Write>(w: &mut W, v: i64, endian: Endian) -> IoResult<()> {
        match endian {
            Endian::Big => w.write_all(&v.to_be_bytes()),
            Endian::Little => w.write_all(&v.to_le_bytes()),
        }
    }

    fn write_f32<W: Write>(w: &mut W, v: f32, endian: Endian) -> IoResult<()> {
        match endian {
            Endian::Big => w.write_all(&v.to_be_bytes()),
            Endian::Little => w.write_all(&v.to_le_bytes()),
        }
    }

    fn write_f64<W: Write>(w: &mut W, v: f64, endian: Endian) -> IoResult<()> {
        match endian {
            Endian::Big => w.write_all(&v.to_be_bytes()),
            Endian::Little => w.write_all(&v.to_le_bytes()),
        }
    }

    fn write_string<W: Write>(w: &mut W, v: &str, endian: Endian) -> IoResult<()> {
        write_i16(w, v.len() as i16, endian)?;
        w.write_all(v.as_bytes())
    }

    fn get_tag_id(tag: &NbtValue) -> u8 {
        match tag {
            NbtValue::Byte(_) => 1,
            NbtValue::Short(_) => 2,
            NbtValue::Int(_) => 3,
            NbtValue::Long(_) => 4,
            NbtValue::Float(_) => 5,
            NbtValue::Double(_) => 6,
            NbtValue::ByteArray(_) => 7,
            NbtValue::String(_) => 8,
            NbtValue::List(_) => 9,
            NbtValue::Compound(_) => 10,
            NbtValue::IntArray(_) => 11,
            NbtValue::LongArray(_) => 12,
        }
    }

    fn write_payload<W: Write>(w: &mut W, tag: &NbtValue, endian: Endian) -> IoResult<()> {
        match tag {
            NbtValue::Byte(v) => write_u8(w, *v as u8),
            NbtValue::Short(v) => write_i16(w, *v, endian),
            NbtValue::Int(v) => write_i32(w, *v, endian),
            NbtValue::Long(v) => write_i64(w, *v, endian),
            NbtValue::Float(v) => write_f32(w, *v, endian),
            NbtValue::Double(v) => write_f64(w, *v, endian),
            NbtValue::ByteArray(v) => {
                write_i32(w, v.len() as i32, endian)?;
                for &b in v {
                    write_u8(w, b as u8)?;
                }
                Ok(())
            }
            NbtValue::String(v) => write_string(w, v, endian),
            NbtValue::List(v) => {
                let type_id = if v.is_empty() { 1 } else { get_tag_id(&v[0]) };
                write_u8(w, type_id)?;
                write_i32(w, v.len() as i32, endian)?;
                for item in v.iter() {
                    write_payload(w, item, endian)?;
                }
                Ok(())
            }
            NbtValue::Compound(v) => write_compound(w, v, endian),
            NbtValue::IntArray(v) => {
                write_i32(w, v.len() as i32, endian)?;
                for &i in v {
                    write_i32(w, i, endian)?;
                }
                Ok(())
            }
            NbtValue::LongArray(v) => {
                write_i32(w, v.len() as i32, endian)?;
                for &l in v {
                    write_i64(w, l, endian)?;
                }
                Ok(())
            }
        }
    }

    fn write_compound<W: Write>(w: &mut W, map: &NbtMap, endian: Endian) -> IoResult<()> {
        write_compound_streaming_list(w, map, endian, &[], &mut |_| Ok(()))
    }

    /// Writes `map`, with the empty list at `path` replaced by what `write_list`
    /// writes: element tag id, length and elements.
    fn write_compound_streaming_list<W: Write>(
        w: &mut W,
        map: &NbtMap,
        endian: Endian,
        path: &[&str],
        write_list: &mut dyn FnMut(&mut W) -> IoResult<()>,
    ) -> IoResult<()> {
        for (name, tag) in map.sorted_entries() {
            write_u8(w, get_tag_id(tag))?;
            write_string(w, name, endian)?;
            match (tag, path) {
                (NbtValue::List(_), [last]) if name == last => write_list(w)?,
                (NbtValue::Compound(inner), [first, rest @ ..]) if name == first => {
                    write_compound_streaming_list(w, inner, endian, rest, write_list)?
                }
                _ => write_payload(w, tag, endian)?,
            }
        }
        write_u8(w, 0) // End tag
    }

    /// [`write_nbt`] for a tree with one huge list, at `path` (keys from the
    /// root): the tree holds an empty list there and `write_list` writes the
    /// real one's element tag id, length and elements.
    pub(crate) fn write_nbt_streaming_list<W: Write>(
        w: &mut W,
        root: &NbtMap,
        root_name: &str,
        endian: Endian,
        path: &[&str],
        mut write_list: impl FnMut(&mut W) -> IoResult<()>,
    ) -> IoResult<()> {
        write_u8(w, 10)?; // Root Compound
        write_string(w, root_name, endian)?;
        write_compound_streaming_list(w, root, endian, path, &mut write_list)
    }

    pub fn write_nbt<W: Write>(
        w: &mut W,
        root: &NbtMap,
        root_name: &str,
        endian: Endian,
    ) -> IoResult<()> {
        write_u8(w, 10)?; // Root Compound
        write_string(w, root_name, endian)?;
        write_compound(w, root, endian)
    }
}

/// Insert `.0` before exponents on integer-mantissa float literals (`1e-05d` -> `1.0e-05d`)
/// outside quoted strings so `quartz_nbt::snbt::parse` accepts standard scientific notation.
fn normalize_snbt_exponents(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(['e', 'E']) {
        return std::borrow::Cow::Borrowed(text);
    }
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out: Option<String> = None;
    let mut copied = 0usize;
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;

    let is_sep = |b: u8| {
        b.is_ascii_whitespace() || matches!(b, b'{' | b'}' | b'[' | b']' | b',' | b':' | b';')
    };

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        let at_start = i == 0 || is_sep(bytes[i - 1]);
        if at_start && (b.is_ascii_digit() || matches!(b, b'+' | b'-')) {
            let mut j = i;
            if matches!(bytes[j], b'+' | b'-') {
                j += 1;
            }
            let digits_start = j;
            while j < len && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > digits_start && j < len && matches!(bytes[j], b'e' | b'E') {
                let exp_pos = j;
                j += 1;
                if j < len && matches!(bytes[j], b'+' | b'-') {
                    j += 1;
                }
                let exp_digits_start = j;
                while j < len && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > exp_digits_start {
                    if j < len && matches!(bytes[j], b'f' | b'F' | b'd' | b'D') {
                        j += 1;
                    }
                    if j == len || is_sep(bytes[j]) {
                        let buf = out.get_or_insert_with(|| String::with_capacity(len + 8));
                        buf.push_str(&text[copied..exp_pos]);
                        buf.push_str(".0");
                        copied = exp_pos;
                        i = j;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&text[copied..]);
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(text),
    }
}

/// Parse one SNBT compound typed or sent by a user.
///
/// `quartz_nbt` calls itself for every nested list and compound, so text
/// nested deeper than [`io::NbtReadLimits`] allows is refused before it can
/// overflow the stack, which would end the process.
pub fn parse_snbt(text: &str) -> Result<NbtCompound, String> {
    let max_depth = io::NbtReadLimits::default().max_depth;
    let (mut depth, mut quote, mut escaped) = (0usize, None, false);
    for c in text.chars() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some(_) if c == '\\' => escaped = true,
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None => match c {
                '\'' | '"' => quote = Some(c),
                '{' | '[' => depth += 1,
                '}' | ']' => depth = depth.saturating_sub(1),
                _ => {}
            },
        }
        if depth > max_depth {
            return Err(format!("nested more than {max_depth} deep"));
        }
    }
    let normalized = normalize_snbt_exponents(text);
    quartz_nbt::snbt::parse(&normalized).map_err(|error| error.to_string())
}

#[cfg(test)]
mod snbt_roundtrip_tests {
    use super::*;

    // Proves the faithful SNBT path behind `getBlockEntitySnbt` / `setBlockEntity`:
    // NbtMap -> quartz -> SNBT string -> parse -> NbtMap is lossless, including a
    // `Long` far above 2^53 (which the structured `to_js_value` would corrupt).
    #[test]
    fn snbt_roundtrip_preserves_types_and_long_precision() {
        let mut inner = NbtMap::new();
        inner.insert("flag".to_string(), NbtValue::Byte(1));
        inner.insert("name".to_string(), NbtValue::String("Bob".to_string()));

        let mut map = NbtMap::new();
        map.insert(
            "LastChanged".to_string(),
            NbtValue::Long(9_007_199_254_740_993),
        ); // 2^53 + 1
        map.insert("Count".to_string(), NbtValue::Byte(64));
        map.insert("Fuel".to_string(), NbtValue::Short(200));
        map.insert("display".to_string(), NbtValue::Compound(inner));
        map.insert(
            "ids".to_string(),
            NbtValue::LongArray(vec![1, i64::MAX, -5]),
        );

        let snbt = quartz_nbt::NbtTag::Compound(map.to_quartz_nbt()).to_snbt();
        let parsed = quartz_nbt::snbt::parse(&snbt).expect("SNBT re-parses");
        let back = NbtMap::from_quartz_nbt(&parsed);

        assert_eq!(back, map, "SNBT round-trip is lossless (incl. Long > 2^53)");
        assert_eq!(
            back.get("LastChanged"),
            Some(&NbtValue::Long(9_007_199_254_740_993))
        );
    }

    /// Regression for Schem-at/Nucleation#82: SNBT exponents without a decimal
    /// point (e.g. `1e-05d`, `1E5f`, `-2e+3d`) parse cleanly without disturbing
    /// quoted strings or unquoted identifiers.
    #[test]
    fn snbt_parses_exponents_without_decimal_point() {
        let parsed = parse_snbt(
            r#"{a:1.0E-5d,b:1e-05d,c:-2E+3f,d:5e2d,list:[1e-5d,2e3d],txt:"1e-05d",k1e2:a1e2}"#,
        )
        .expect("SNBT with integer-mantissa exponents should parse");
        let map = NbtMap::from_quartz_nbt(&parsed);
        assert_eq!(map.get("a"), Some(&NbtValue::Double(1e-5)));
        assert_eq!(map.get("b"), Some(&NbtValue::Double(1e-5)));
        assert_eq!(map.get("c"), Some(&NbtValue::Float(-2000.0)));
        assert_eq!(map.get("d"), Some(&NbtValue::Double(500.0)));
        assert_eq!(
            map.get("txt"),
            Some(&NbtValue::String("1e-05d".to_string()))
        );
        assert_eq!(map.get("k1e2"), Some(&NbtValue::String("a1e2".to_string())));
    }
}

#[cfg(test)]
mod bounded_nbt_tests {
    use super::io::{read_nbt_with_limits, NbtReadLimits};
    use super::{Endian, NbtMap, NbtValue};

    // Build independent wire fixtures rather than relying on our writer to
    // generate the encoding that the reader is meant to accept.
    fn append_string(bytes: &mut Vec<u8>, encoded: &[u8], endian: Endian) {
        let len = u16::try_from(encoded.len()).unwrap();
        bytes.extend_from_slice(&match endian {
            Endian::Big => len.to_be_bytes(),
            Endian::Little => len.to_le_bytes(),
        });
        bytes.extend_from_slice(encoded);
    }

    fn string_fixture(encoded: &[u8], endian: Endian) -> Vec<u8> {
        let mut bytes = vec![10, 0, 0, 8]; // Root compound, empty name, string.
        append_string(&mut bytes, b"s", endian);
        append_string(&mut bytes, encoded, endian);
        bytes.push(0);
        bytes
    }

    #[test]
    fn java_modified_utf8_preserves_nested_names_emoji_and_nul() {
        // U+1F34C, exactly the surrogate-pair encoding encountered in a
        // Litematica plot's signs. Java writes six bytes instead of four.
        let banana = [0xed, 0xa0, 0xbc, 0xed, 0xbd, 0x8c];
        let mut bytes = vec![10];
        append_string(&mut bytes, &banana, Endian::Big); // Root name.
        bytes.push(10);
        append_string(&mut bytes, &banana, Endian::Big); // Compound name.
        bytes.push(8);
        append_string(&mut bytes, &banana, Endian::Big); // String name.
        let mut value = banana.repeat(2);
        value.extend_from_slice(&[0xc0, 0x80]);
        append_string(&mut bytes, &value, Endian::Big);
        bytes.extend_from_slice(&[0, 0]);

        let mut nested = NbtMap::new();
        nested.insert(
            "\u{1f34c}".into(),
            NbtValue::String("\u{1f34c}\u{1f34c}\0".into()),
        );
        let mut expected = NbtMap::new();
        expected.insert("\u{1f34c}".into(), NbtValue::Compound(nested));
        assert_eq!(
            read_nbt_with_limits(&mut bytes.as_slice(), Endian::Big, NbtReadLimits::default())
                .unwrap(),
            NbtValue::Compound(expected)
        );
    }

    #[test]
    fn java_modified_utf8_keeps_standard_utf8_compatible_in_both_endians() {
        let value = "ASCII \u{e9}\u{65e5}\u{1f34c}\0";
        let mut expected = NbtMap::new();
        expected.insert("s".into(), NbtValue::String(value.into()));
        for endian in [Endian::Big, Endian::Little] {
            let bytes = string_fixture(value.as_bytes(), endian);
            assert_eq!(
                read_nbt_with_limits(&mut bytes.as_slice(), endian, NbtReadLimits::default())
                    .unwrap(),
                NbtValue::Compound(expected.clone())
            );
        }
    }

    #[test]
    fn java_modified_utf8_rejects_malformed_sequences() {
        for encoded in [
            &[0xed, 0xa0, 0xbc][..], // High surrogate without its low surrogate.
            &[0xed, 0xbd, 0x8c][..], // Low surrogate alone.
            &[0xed, 0xa0, 0xbc, 0xed, 0xa0, 0xbc][..], // Two high surrogates.
            &[0xc0, 0x81][..], // Overlong encoding other than modified NUL.
            &[0xff][..],
        ] {
            let bytes = string_fixture(encoded, Endian::Big);
            let error = read_nbt_with_limits(
                &mut bytes.as_slice(),
                Endian::Big,
                NbtReadLimits::default(),
            )
            .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn java_modified_utf8_does_not_relax_bedrock_or_string_byte_limits() {
        for encoded in [
            &[0xed, 0xa0, 0xbc, 0xed, 0xbd, 0x8c][..],
            &[0xc0, 0x80][..],
        ] {
            let bytes = string_fixture(encoded, Endian::Little);
            let error = read_nbt_with_limits(
                &mut bytes.as_slice(),
                Endian::Little,
                NbtReadLimits::default(),
            )
            .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        }
        let bytes = string_fixture(&[0xed, 0xa0, 0xbc, 0xed, 0xbd, 0x8c], Endian::Big);
        let limits = NbtReadLimits {
            max_string_bytes: 5,
            ..NbtReadLimits::default()
        };
        let error = read_nbt_with_limits(&mut bytes.as_slice(), Endian::Big, limits).unwrap_err();
        assert!(error.to_string().contains("NBT string limit exceeded"));
    }

    #[test]
    fn negative_collection_length_is_rejected_before_allocation() {
        let bytes = [
            10, 0, 0, // root compound + empty name
            9, 0, 1, b'l', // named list
            1,    // byte element type
            0xff, 0xff, 0xff, 0xff, // negative length
        ];
        let error =
            read_nbt_with_limits(&mut bytes.as_slice(), Endian::Big, NbtReadLimits::default())
                .unwrap_err();
        assert!(error.to_string().contains("negative NBT collection"));
    }
}

#[cfg(test)]
mod deterministic_write_tests {
    use super::*;

    fn fixture(reverse: bool) -> NbtMap {
        let mut child = NbtMap::new();
        for key in if reverse {
            ["z", "a", "m"]
        } else {
            ["m", "a", "z"]
        } {
            child.insert(key.into(), NbtValue::Long(9_007_199_254_740_993));
        }
        let mut root = NbtMap::new();
        root.insert(
            "nested".into(),
            NbtValue::List(vec![NbtValue::Compound(child)]),
        );
        root.insert(
            "ordered".into(),
            NbtValue::List(vec![NbtValue::Int(2), NbtValue::Int(1)]),
        );
        root
    }

    #[test]
    fn independent_maps_serialize_identically_in_both_endians_and_snbt() {
        for endian in [Endian::Big, Endian::Little] {
            let mut expected = Vec::new();
            io::write_nbt(&mut expected, &fixture(false), "test", endian).unwrap();
            for i in 0..16 {
                let mut actual = Vec::new();
                io::write_nbt(&mut actual, &fixture(i % 2 == 0), "test", endian).unwrap();
                assert_eq!(expected, actual);
            }
        }
        let expected = NbtTag::Compound(fixture(false).to_quartz_nbt()).to_snbt();
        assert_eq!(
            expected,
            NbtTag::Compound(fixture(true).to_quartz_nbt()).to_snbt()
        );
    }

    #[test]
    fn canonicalization_preserves_list_order_and_array_allocations() {
        let mut root = fixture(false).to_quartz_nbt();
        let array = vec![1_i8; 1024];
        let ptr = array.as_ptr();
        root.insert("array", NbtTag::ByteArray(array));
        let ordered = root.get::<_, &NbtTag>("ordered").unwrap().clone();
        canonicalize_compound(&mut root);
        assert_eq!(root.get::<_, &NbtTag>("ordered").unwrap(), &ordered);
        if let NbtTag::ByteArray(array) = root.get::<_, &NbtTag>("array").unwrap() {
            assert_eq!(array.as_ptr(), ptr);
        } else {
            panic!("array type changed");
        }
    }

    /// `{before, wrap: {list, sibling}, tail}` and the same without the list.
    fn tree_with_list(list: NbtValue) -> (NbtMap, NbtMap) {
        let tree = |list: Option<NbtValue>| {
            let mut wrap = NbtMap::new();
            wrap.insert("sibling".into(), NbtValue::Short(7));
            if let Some(list) = list {
                wrap.insert("list".into(), list);
            }
            let mut root = fixture(false);
            root.insert("list".into(), NbtValue::List(vec![NbtValue::Int(9)]));
            root.insert("wrap".into(), NbtValue::Compound(wrap));
            root
        };
        (tree(Some(list)), tree(None))
    }

    #[test]
    fn streamed_int_lists_match_the_tree() {
        let ints = |v: &[i32]| NbtValue::List(v.iter().map(|&i| NbtValue::Int(i)).collect());
        let layers = [vec![1, -1, i32::MIN], vec![], vec![5]];
        let (full, rest) =
            tree_with_list(NbtValue::List(layers.iter().map(|l| ints(l)).collect()));
        for endian in [Endian::Big, Endian::Little] {
            let mut bytes = Vec::new();
            io::write_nbt(&mut bytes, &full, "root", endian).unwrap();
            let read = |max_nodes| {
                let limits = io::NbtReadLimits {
                    max_nodes,
                    ..Default::default()
                };
                let mut lists = Vec::new();
                let map = io::read_nbt_streaming_list(
                    &mut bytes.as_slice(),
                    endian,
                    limits,
                    &["wrap", "list"],
                    |list| {
                        lists = list.int_lists()?;
                        Ok(())
                    },
                )?;
                let whole = io::read_nbt_with_limits(&mut bytes.as_slice(), endian, limits);
                Ok::<_, std::io::Error>((map, lists, whole))
            };
            let (map, lists, _) = read(usize::MAX).unwrap();
            assert_eq!(map, rest);
            assert_eq!(lists, layers);
            // The node limit counts streamed elements like any others.
            for max_nodes in 1..40 {
                let tree = io::read_nbt_with_limits(
                    &mut bytes.as_slice(),
                    endian,
                    io::NbtReadLimits {
                        max_nodes,
                        ..Default::default()
                    },
                );
                assert_eq!(read(max_nodes).is_ok(), tree.is_ok(), "{max_nodes} nodes");
            }
            for cut in 0..bytes.len() {
                let result = io::read_nbt_streaming_list(
                    &mut &bytes[..cut],
                    endian,
                    Default::default(),
                    &["wrap", "list"],
                    |list| list.int_lists().map(drop),
                );
                assert!(result.is_err(), "cut at {cut}");
            }
        }
    }

    #[test]
    fn streamed_list_writes_the_bytes_of_the_tree() {
        let (full, _) =
            tree_with_list(NbtValue::List(vec![NbtValue::Int(3), NbtValue::Int(-4)]));
        let (placeholder, _) = tree_with_list(NbtValue::List(Vec::new()));
        let mut expected = Vec::new();
        io::write_nbt(&mut expected, &full, "root", Endian::Little).unwrap();
        let mut actual = Vec::new();
        io::write_nbt_streaming_list(
            &mut actual,
            &placeholder,
            "root",
            Endian::Little,
            &["wrap", "list"],
            |w| {
                w.push(3);
                for v in [2i32, 3, -4] {
                    w.extend_from_slice(&v.to_le_bytes());
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(actual, expected);
    }
}
