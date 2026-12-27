use crate::block_entity::BlockEntity;
use crate::block_entity_store::BlockEntityStore;
use crate::block_position::BlockPosition;
use crate::bounding_box::BoundingBox;
use crate::entity::Entity;
use crate::region_storage::Storage;
use crate::BlockState;
use quartz_nbt::{NbtCompound, NbtList, NbtTag};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;


/// Serde form of `Region::blocks`. The field was `Vec<usize>` when snapshot
/// versions 1–3 were written, and bincode encodes it positionally as u64
/// elements, so keep that wire shape for compatibility.
mod blocks_wire {
    use serde::de::{Error, SeqAccess, Visitor};
    use serde::ser::SerializeSeq;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(blocks: &[u32], serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(blocks.len()))?;
        for &b in blocks {
            seq.serialize_element(&(b as u64))?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u32>, D::Error> {
        struct BlocksVisitor;
        impl<'de> Visitor<'de> for BlocksVisitor {
            type Value = Vec<u32>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a sequence of palette indices")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<u32>, A::Error> {
                // Cap the pre-allocation: the length prefix is untrusted.
                let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(1 << 24));
                while let Some(v) = seq.next_element::<u64>()? {
                    out.push(
                        u32::try_from(v)
                            .map_err(|_| A::Error::custom("palette index exceeds u32"))?,
                    );
                }
                Ok(out)
            }
        }
        deserializer.deserialize_seq(BlocksVisitor)
    }
}

/// Allocate `len` zeroed (air) voxels without panicking on failure.
///
/// Uses `alloc_zeroed`, so large regions get lazily-zeroed pages from the OS
/// instead of an explicit memset of the whole volume.
pub(crate) fn try_zeroed_blocks(len: usize) -> Result<Vec<u32>, String> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let layout = std::alloc::Layout::array::<u32>(len)
        .map_err(|_| format!("Cannot allocate region with {len} blocks: size overflow"))?;
    // SAFETY: `layout` has non-zero size. A non-null pointer from
    // `alloc_zeroed` with the layout of `[u32; len]` is exactly what
    // `Vec::from_raw_parts` requires for length and capacity `len`, and zero
    // is a valid `u32`.
    unsafe {
        let ptr = std::alloc::alloc_zeroed(layout) as *mut u32;
        if ptr.is_null() {
            return Err(format!(
                "Cannot allocate region with {len} blocks: out of memory"
            ));
        }
        Ok(Vec::from_raw_parts(ptr, len, len))
    }
}

/// Serde form of [`Region`]: the bounds and their dense blocks, field for
/// field what snapshot versions 1–3 and `get_json_string` have always held.
#[derive(Serialize, Deserialize)]
struct RegionWire {
    name: String,
    position: (i32, i32, i32),
    size: (i32, i32, i32),
    #[serde(with = "blocks_wire")]
    blocks: Vec<u32>,
    palette: Vec<BlockState>,
    entities: Vec<Entity>,
    block_entities: BlockEntityStore,
}

impl From<Region> for RegionWire {
    fn from(region: Region) -> Self {
        let blocks = region.dense_blocks().into_owned();
        RegionWire {
            name: region.name,
            position: region.position,
            size: region.size,
            blocks,
            palette: region.palette,
            entities: region.entities,
            block_entities: region.block_entities,
        }
    }
}

impl TryFrom<RegionWire> for Region {
    type Error = String;

    /// Content caches are rebuilt by the loader.
    fn try_from(wire: RegionWire) -> Result<Self, String> {
        let bbox = BoundingBox::try_from_position_and_size(wire.position, wire.size)?;
        if wire.blocks.len() as u64 != bbox.volume() {
            return Err("Region block data does not match the region volume".into());
        }
        if wire.blocks.iter().any(|&b| b as usize >= wire.palette.len()) {
            return Err("Region block data references a missing palette entry".into());
        }
        let mut region = Region {
            name: wire.name,
            position: wire.position,
            size: wire.size,
            storage: Storage::empty(),
            palette: wire.palette,
            entities: wire.entities,
            block_entities: wire.block_entities,
            palette_index: FxHashMap::default(),
            bbox: bbox.clone(),
            tight_bounds: None,
            cached_air_index: 0,
            non_air_count: 0,
            last_palette_idx: 0,
        };
        region.rebuild_air_index();
        region.storage = Storage::from_dense(bbox, wire.blocks, region.background());
        Ok(region)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(into = "RegionWire", try_from = "RegionWire")]
pub struct Region {
    pub name: String,
    /// The region's extent: what it was created or loaded with, grown by
    /// every write outside it. Storage may extend further (growth padding),
    /// but nothing outside these bounds is observable.
    pub position: (i32, i32, i32),
    pub size: (i32, i32, i32),
    /// Palette index per cell of a storage box that contains the bounds.
    /// Cells outside the bounds are air.
    storage: Storage,
    pub(crate) palette: Vec<BlockState>,
    pub entities: Vec<Entity>,
    pub block_entities: BlockEntityStore,
    /// Reverse palette lookup keyed by BlockState. FxHashMap because the
    /// palette is hit on every `set_block` call and BlockState's std
    /// hash is wasted cycles on a small-cardinality set.
    #[serde(skip, default = "FxHashMap::default")]
    palette_index: FxHashMap<BlockState, usize>,

    /// The region's bounds (`position`/`size`).
    #[serde(skip)]
    bbox: BoundingBox,

    /// Tracks the actual min/max coordinates of non-air blocks placed in this region
    /// Unlike bbox (which is pre-allocated for performance), tight_bounds only covers
    /// the space that actually contains blocks
    #[serde(skip)]
    tight_bounds: Option<BoundingBox>,

    #[serde(skip)]
    cached_air_index: u32,
    #[serde(skip)]
    non_air_count: usize,
    /// 1-entry MRU cache of the last palette index looked up or inserted.
    /// Avoids hashing `BlockState` or scanning the palette on repeated placements
    /// of the same block.
    #[serde(skip)]
    last_palette_idx: usize,
}

impl Region {
    pub fn new(name: String, position: (i32, i32, i32), size: (i32, i32, i32)) -> Self {
        Self::try_new(name, position, size)
            .expect("region bounds or allocation exceed supported limits")
    }

    /// Construct a region without panicking on invalid bounds, arithmetic overflow,
    /// or allocation failure.
    pub fn try_new(
        name: String,
        position: (i32, i32, i32),
        size: (i32, i32, i32),
    ) -> Result<Self, String> {
        let bounding_box = BoundingBox::try_from_position_and_size(position, size)?;
        let dimension = |min: i32, max: i32, axis: &str| {
            let value = i64::from(max) - i64::from(min) + 1;
            i32::try_from(value)
                .map_err(|_| format!("Region {axis} dimension {value} exceeds i32 limits"))
        };
        let dimensions = (
            dimension(bounding_box.min.0, bounding_box.max.0, "X")?,
            dimension(bounding_box.min.1, bounding_box.max.1, "Y")?,
            dimension(bounding_box.min.2, bounding_box.max.2, "Z")?,
        );
        let position_and_size = (bounding_box.min, dimensions);

        let mut palette = Vec::new();
        let mut palette_index: FxHashMap<BlockState, usize> = FxHashMap::default();

        let air = BlockState::new("minecraft:air".to_string());
        palette.push(air.clone());
        palette_index.insert(air, 0);

        let storage = Storage::new(bounding_box.clone(), 0)?;

        let mut region = Region {
            name,
            position: position_and_size.0,
            size: position_and_size.1,
            storage,
            palette,
            palette_index,
            entities: Vec::new(),
            block_entities: BlockEntityStore::default(),
            bbox: bounding_box,
            tight_bounds: None,
            cached_air_index: 0,
            non_air_count: 0,
            last_palette_idx: 0,
        };
        region.rebuild_air_index();
        Ok(region)
    }

    /// Re-derive the bounds after `position`/`size` were changed directly,
    /// growing the storage if they no longer fit in it.
    pub fn rebuild_bbox(&mut self) {
        self.bbox = BoundingBox::from_position_and_size(self.position, self.size);
        let storage = self.storage.bounds();
        if !(storage.contains(self.bbox.min) && storage.contains(self.bbox.max)) {
            let grown = storage.union(&self.bbox);
            self.storage.grow(grown);
        }
    }

    /// The value cells take when nothing was written to them: the air index
    /// (index 0 if the palette has no air).
    fn background(&self) -> u32 {
        if self.cached_air_index == u32::MAX {
            0
        } else {
            self.cached_air_index
        }
    }

    /// Replace the storage with `blocks`, laid out over `position`/`size`
    /// x fastest, then z, then y; they also become the bounds. Set the
    /// palette first. Caches derived from the content are the caller's to
    /// rebuild.
    pub(crate) fn set_storage(
        &mut self,
        position: (i32, i32, i32),
        size: (i32, i32, i32),
        blocks: Vec<u32>,
    ) {
        self.position = position;
        self.size = size;
        self.bbox = BoundingBox::from_position_and_size(position, size);
        self.rebuild_air_index();
        self.storage = Storage::from_dense(self.bbox.clone(), blocks, self.background());
    }

    /// Adopt pre-built `Storage` over `position`/`size`. Set `palette` first.
    pub(crate) fn set_built_storage(
        &mut self,
        position: (i32, i32, i32),
        size: (i32, i32, i32),
        storage: Storage,
    ) {
        self.position = position;
        self.size = size;
        self.bbox = BoundingBox::from_position_and_size(position, size);
        self.rebuild_air_index();
        self.storage = storage;
    }

    /// Read-only access to the region's backing storage for crate-internal
    /// fast paths (chunked meshing, streaming export).
    #[inline]
    pub(crate) fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Count cells per palette index and compute tight non-air bounds.
    /// Uniform 16³ chunks are counted in O(1) without visiting individual cells.
    pub fn palette_counts(&self) -> (Vec<usize>, Option<BoundingBox>) {
        self.storage.palette_counts(self.palette.len(), self.cached_air_index)
    }

    /// Borrow the region's block state palette without cloning.
    #[inline]
    pub fn palette_slice(&self) -> &[BlockState] {
        &self.palette
    }

    /// Recompute cached_air_index from the palette.
    pub(crate) fn rebuild_air_index(&mut self) {
        self.cached_air_index = self
            .palette
            .iter()
            .position(|b| b.name == "minecraft:air")
            .map_or(u32::MAX, |i| i as u32);
    }

    /// Recount non-air blocks by scanning the blocks array.
    pub(crate) fn rebuild_non_air_count(&mut self) {
        self.rescan_content();
    }

    /// Rebuild tight bounds by scanning all blocks
    /// This is typically called after deserialization
    pub fn rebuild_tight_bounds(&mut self) {
        self.rescan_content();
    }

    /// Recompute `non_air_count` and `tight_bounds` together in one pass.
    pub(crate) fn rescan_content(&mut self) {
        let (count, bounds) = self.storage.content(self.cached_air_index);
        self.non_air_count = count;
        self.tight_bounds = bounds;
    }

    #[inline]
    pub fn get_or_insert_in_palette(&mut self, block: &BlockState) -> usize {
        if let Some(last) = self.palette.get(self.last_palette_idx) {
            if last == block {
                return self.last_palette_idx;
            }
        }
        let index = match self.palette_index.get(block) {
            Some(&index) => index,
            None => {
                let index = self.palette.len();
                self.palette.push(block.clone());
                self.palette_index.insert(block.clone(), index);
                index
            }
        };
        self.last_palette_idx = index;
        index
    }

    pub fn is_empty(&self) -> bool {
        self.non_air_count == 0
    }

    /// An empty 1×1×1 region has no meaningful position yet: move it to the
    /// first written cell so that growth starts there. Moves in place, so
    /// the palette, entities and block entities are kept.
    #[inline]
    pub(crate) fn recenter_if_empty_unit(&mut self, position: (i32, i32, i32)) {
        if self.size == (1, 1, 1)
            && *self.storage.bounds() == self.bbox
            && self.position != position
            && self.is_empty()
        {
            let (dx, dy, dz) = (
                position.0.wrapping_sub(self.position.0),
                position.1.wrapping_sub(self.position.1),
                position.2.wrapping_sub(self.position.2),
            );
            // The offset may wrap; adding it back wraps to `position`.
            self.storage.translate(dx, dy, dz);
            self.position = position;
            self.bbox = BoundingBox::from_position_and_size(position, self.size);
        }
    }

    pub fn has_non_air_blocks(&self) -> bool {
        self.non_air_count > 0
    }

    pub fn count_non_air_blocks(&self) -> usize {
        self.non_air_count
    }

    pub(crate) fn rebuild_palette_index(&mut self) {
        self.palette_index =
            FxHashMap::with_capacity_and_hasher(self.palette.len(), Default::default());
        for (index, block) in self.palette.iter().enumerate() {
            self.palette_index.insert(block.clone(), index);
        }
    }

    pub fn get_block_entities_as_list(&self) -> Vec<BlockEntity> {
        self.block_entities
            .iter()
            .map(|(position, template)| {
                let mut entity = template.clone();
                entity.position = position;
                entity
            })
            .collect()
    }

    pub fn set_block(&mut self, x: i32, y: i32, z: i32, block: &BlockState) -> bool {
        if !self.is_in_region(x, y, z) {
            self.expand_to_fit(x, y, z);
        }

        let palette_index = self.get_or_insert_in_palette(block) as u32;
        let old_palette_index = self.storage.set(x, y, z, palette_index);

        // Update non_air_count based on old vs new block
        let old_is_air = old_palette_index == self.cached_air_index;
        let new_is_air = palette_index == self.cached_air_index;
        if old_is_air && !new_is_air {
            self.non_air_count += 1;
        } else if !old_is_air && new_is_air {
            self.non_air_count -= 1;
            self.shrink_tight_bounds_after_removal(x, y, z);
        }

        // Update tight bounds if this is a non-air block
        if !new_is_air {
            self.update_tight_bounds(x, y, z);
        }

        true
    }

    pub fn set_block_entity(&mut self, position: BlockPosition, block_entity: BlockEntity) -> bool {
        self.block_entities
            .insert((position.x, position.y, position.z), block_entity);
        true
    }

    pub fn get_block_entity(&self, position: BlockPosition) -> Option<&BlockEntity> {
        self.block_entities
            .get(&(position.x, position.y, position.z))
    }

    pub fn get_bounding_box(&self) -> BoundingBox {
        self.bbox.clone()
    }

    #[inline(always)]
    pub fn is_in_region(&self, x: i32, y: i32, z: i32) -> bool {
        self.bbox.contains((x, y, z))
    }

    pub fn get_dimensions(&self) -> (i32, i32, i32) {
        self.bbox.get_dimensions()
    }

    /// Position of the `index`-th cell of the region's bounds, x fastest,
    /// then z, then y (`index < self.volume()`).
    #[inline]
    pub fn bounds_cell(&self, index: usize) -> (i32, i32, i32) {
        let w = self.size.0 as usize;
        let wl = w * self.size.2 as usize;
        (
            self.position.0 + (index % w) as i32,
            self.position.1 + (index / wl) as i32,
            self.position.2 + ((index / w) % self.size.2 as usize) as i32,
        )
    }

    /// The storage box: the bounds plus growth padding.
    #[cfg_attr(not(feature = "bridge"), allow(dead_code))]
    pub(crate) fn storage_bounds(&self) -> BoundingBox {
        self.storage.bounds().clone()
    }

    /// `(x, y, z, cells)` segments covering every row of the region's
    /// bounds, x fastest, then z, then y; `x` is the segment's first column.
    pub(crate) fn bounded_rows(&self) -> impl Iterator<Item = (i32, i32, i32, crate::region_storage::RowSeg<'_>)> + '_ {
        let (min, max) = (self.bbox.min, self.bbox.max);
        (min.1..=max.1).flat_map(move |y| {
            (min.2..=max.2).flat_map(move |z| {
                self.storage
                    .row(y, z, min.0, max.0)
                    .map(move |(x, cells)| (x, y, z, cells))
            })
        })
    }

    /// Copy cells `start..start + out.len()` of the bounds (x fastest, then z,
    /// then y) into `out`, stopping at the end of the bounds. Returns the
    /// number of cells copied.
    #[cfg_attr(not(feature = "bridge"), allow(dead_code))]
    pub(crate) fn copy_cells(&self, start: usize, out: &mut [u32]) -> usize {
        let total = self.volume().saturating_sub(start).min(out.len());
        let mut copied = 0;
        while copied < total {
            let (x, y, z) = self.bounds_cell(start + copied);
            let run = (total - copied).min((self.bbox.max.0 - x + 1) as usize);
            let x_end = x + run as i32 - 1;
            for (_, cells) in self.storage.row(y, z, x, x_end) {
                out[copied..copied + cells.len()].copy_from_slice(&cells);
                copied += cells.len();
            }
        }
        total
    }

    /// The palette indices of the region's bounds, laid out x fastest, then
    /// z, then y. Borrowed when the storage holds exactly the bounds densely.
    pub(crate) fn dense_blocks(&self) -> std::borrow::Cow<'_, [u32]> {
        self.storage.dense(&self.bbox)
    }

    /// Update the tight bounds to include the given coordinate
    fn update_tight_bounds(&mut self, x: i32, y: i32, z: i32) {
        if let Some(bounds) = &mut self.tight_bounds {
            if x < bounds.min.0 {
                bounds.min.0 = x;
            }
            if x > bounds.max.0 {
                bounds.max.0 = x;
            }
            if y < bounds.min.1 {
                bounds.min.1 = y;
            }
            if y > bounds.max.1 {
                bounds.max.1 = y;
            }
            if z < bounds.min.2 {
                bounds.min.2 = z;
            }
            if z > bounds.max.2 {
                bounds.max.2 = z;
            }
        } else {
            self.tight_bounds = Some(BoundingBox::new((x, y, z), (x, y, z)));
        }
    }

    /// Repair tight bounds after clearing an occupied cell.
    ///
    /// Additions can update the cached box in O(1), but a removal only changes
    /// the box when it removes the last block on one of its six faces. Nearby
    /// occupied cells often prove a face is still present, even on a single
    /// layer. Fall back to a scan only for faces without such a witness. Clearing the
    /// final block is handled directly so an empty region never reports stale
    /// content bounds.
    fn shrink_tight_bounds_after_removal(&mut self, x: i32, y: i32, z: i32) {
        if self.non_air_count == 0 {
            self.tight_bounds = None;
            return;
        }

        let Some(b) = &self.tight_bounds else { return };
        let (lo, hi) = (b.min, b.max);
        let mut faces = [
            x == lo.0 || x == hi.0,
            y == lo.1 || y == hi.1,
            z == lo.2 || z == hi.2,
        ];
        if !faces.contains(&true) {
            return;
        }
        // A neighbour along X witnesses both the Y and Z faces, etc.
        for (axis, p, min, max) in [(0, x, lo.0, hi.0), (1, y, lo.1, hi.1), (2, z, lo.2, hi.2)] {
            let occupied = |q| {
                let mut pos = [x, y, z];
                pos[axis] = q;
                self.storage.get(pos[0], pos[1], pos[2]) != self.cached_air_index
            };
            if (p < max && occupied(p + 1)) || (p > min && occupied(p - 1)) {
                if !faces[axis] {
                    return;
                }
                faces = [false; 3];
                faces[axis] = true;
            }
        }
        self.rebuild_tight_bounds();
    }

    /// Get the tight bounding box (actual min/max coordinates of placed non-air blocks)
    /// Returns None if no non-air blocks have been placed yet
    pub fn get_tight_bounds(&self) -> Option<BoundingBox> {
        self.tight_bounds.clone()
    }

    /// Get the tight dimensions (width, height, length) of actual block content
    /// Returns (0, 0, 0) if no non-air blocks have been placed yet
    pub fn get_tight_dimensions(&self) -> (i32, i32, i32) {
        self.tight_bounds
            .as_ref()
            .map(|bounds| bounds.get_dimensions())
            .unwrap_or((0, 0, 0))
    }

    /// Whether the allocated region is already the minimal box containing all
    /// blocks and entities. Exporters use this to borrow the region directly
    /// instead of cloning and compacting an already-compact input.
    pub(crate) fn is_content_compact(&self) -> bool {
        *self.storage.bounds() == self.bbox && self.get_content_bounds().as_ref() == Some(&self.bbox)
    }

    /// Create a compacted region sized to cover all content: non-air blocks,
    /// entities, and block entities. This is used for exporting schematics so
    /// that Litematica (which filters entities outside the region bbox) keeps
    /// every entity/block entity that was added.
    ///
    /// Returns a minimal 1x1x1 clone if the region has no content at all.
    pub fn to_compact(&self) -> Region {
        if self.is_content_compact() {
            return self.clone();
        }
        let Some(content_bounds) = self.get_content_bounds() else {
            let bounds = BoundingBox::new((0, 0, 0), (0, 0, 0));
            return self.empty_like(&bounds);
        };

        self.to_compact_with_content_bounds(&content_bounds)
    }

    /// An empty region over `bounds` sharing this region's name and palette.
    fn empty_like(&self, bounds: &BoundingBox) -> Region {
        let (position, size) = bounds.to_position_and_size();
        let storage = Storage::new(bounds.clone(), self.background())
            .expect("region bounds or allocation exceed supported limits");
        Region {
            name: self.name.clone(),
            position,
            size,
            storage,
            palette: self.palette.clone(),
            entities: Vec::new(),
            block_entities: BlockEntityStore::default(),
            palette_index: self.palette_index.clone(),
            bbox: bounds.clone(),
            tight_bounds: None,
            cached_air_index: self.cached_air_index,
            non_air_count: 0,
            last_palette_idx: self.last_palette_idx,
        }
    }

    /// Compaction to `content_bounds`: the tight bounds plus any entity and
    /// block-entity positions. Cells outside the tight bounds are air.
    fn to_compact_with_content_bounds(&self, content_bounds: &BoundingBox) -> Region {
        let mut compact = self.empty_like(content_bounds);
        if let Some(tight_bounds) = &self.tight_bounds {
            compact.storage.copy_box_from(&self.storage, tight_bounds);
        }

        // Compaction copies every occupied cell, so the cached count carries
        // over unchanged.
        compact.non_air_count = self.non_air_count;
        compact.tight_bounds = self.tight_bounds.clone();
        compact.block_entities = self.block_entities.clone();
        compact.entities = self.entities.clone();

        compact
    }

    #[inline]
    pub fn get_block(&self, x: i32, y: i32, z: i32) -> Option<&BlockState> {
        if !self.is_in_region(x, y, z) {
            return None;
        }
        self.palette.get(self.storage.get(x, y, z) as usize)
    }

    pub fn get_block_index(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        if !self.is_in_region(x, y, z) {
            return None;
        }
        Some(self.storage.get(x, y, z) as usize)
    }

    pub fn volume(&self) -> usize {
        (self.size.0 as usize)
            .saturating_mul(self.size.1 as usize)
            .saturating_mul(self.size.2 as usize)
    }

    /// Grow the region so it contains `(x, y, z)`. Fast path for single-point
    /// growth (the dominant `set_block` path) that avoids checking a 2-corner
    /// box twice.
    #[inline]
    pub fn expand_to_fit(&mut self, x: i32, y: i32, z: i32) {
        let (lo, hi) = (self.bbox.min, self.bbox.max);
        if self.bbox.contains((x, y, z)) {
            return;
        }
        let wanted = BoundingBox::new(
            (lo.0.min(x), lo.1.min(y), lo.2.min(z)),
            (hi.0.max(x), hi.1.max(y), hi.2.max(z)),
        );
        let storage = self.storage.bounds();
        if storage.contains((x, y, z)) {
            self.set_bounds(wanted);
        } else {
            self.ensure_bounds_slow((x, y, z), (x, y, z), wanted);
        }
    }

    /// Ensure the region covers the given bounds, expanding if necessary.
    ///
    /// The bounds grow exactly to cover the request; the storage behind them
    /// grows geometrically and per axis, and only in the direction that
    /// overflowed: an axis of extent `e` grows by at least `max(e / 2, 16)`
    /// cells. A range request into an untouched region (a fill or stamp into
    /// a fresh schematic) allocates exactly its footprint instead. Reallocations are therefore O(log n) per axis however the
    /// region is grown (cell by cell, or by repeated stamps), and the
    /// allocation is never more than ~1.5× the touched extent on any axis.
    /// (A fixed ±64 pad used to turn a few hundred scattered blocks into a
    /// 1.6M-voxel region, while `size / 2` on a thin axis grew it one cell at
    /// a time.)
    #[inline]
    pub fn ensure_bounds(&mut self, min: (i32, i32, i32), max: (i32, i32, i32)) {
        let (lo, hi) = (self.bbox.min, self.bbox.max);
        if self.bbox.contains(min) && self.bbox.contains(max) {
            return;
        }
        let wanted = BoundingBox::new(
            (lo.0.min(min.0).min(max.0), lo.1.min(min.1).min(max.1), lo.2.min(min.2).min(max.2)),
            (hi.0.max(min.0).max(max.0), hi.1.max(min.1).max(max.1), hi.2.max(min.2).max(max.2)),
        );
        let storage = self.storage.bounds();
        if storage.contains(wanted.min) && storage.contains(wanted.max) {
            // The common case: the write lands in growth padding.
            self.set_bounds(wanted);
        } else {
            self.ensure_bounds_slow(min, max, wanted);
        }
    }

    #[inline]
    fn set_bounds(&mut self, bounds: BoundingBox) {
        self.position = bounds.min;
        self.size = bounds.get_dimensions();
        self.bbox = bounds;
    }

    /// [`Self::ensure_bounds`] when the storage must change.
    #[cold]
    #[inline(never)]
    fn ensure_bounds_slow(
        &mut self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        wanted: BoundingBox,
    ) {
        let untouched = self.size == (1, 1, 1)
            && *self.storage.bounds() == self.bbox
            && self.is_empty()
            && self.block_entities.is_empty()
            && self.entities.is_empty();
        let well_formed = min.0 <= max.0 && min.1 <= max.1 && min.2 <= max.2;
        if untouched && well_formed && min != max && self.cached_air_index == 0 {
            let bounds = BoundingBox::new(min, max);
            if let Ok(storage) = Storage::new(bounds.clone(), 0) {
                self.storage = storage;
                self.set_bounds(bounds);
                return;
            }
        }

        fn grow(cur_min: i32, cur_max: i32, req_min: i32, req_max: i32) -> (i32, i32) {
            const MIN_STEP: i64 = 16;
            let (cur_min, cur_max) = (cur_min as i64, cur_max as i64);
            let step = ((cur_max - cur_min + 1) / 2).max(MIN_STEP);
            let clamp = |v: i64| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            let new_min = if (req_min as i64) < cur_min {
                (req_min as i64).min(cur_min - step)
            } else {
                cur_min
            };
            let new_max = if (req_max as i64) > cur_max {
                (req_max as i64).max(cur_max + step)
            } else {
                cur_max
            };
            (clamp(new_min), clamp(new_max))
        }

        let alloc = self.storage.bounds().clone();
        let (min_x, max_x) = grow(alloc.min.0, alloc.max.0, wanted.min.0, wanted.max.0);
        let (min_y, max_y) = grow(alloc.min.1, alloc.max.1, wanted.min.1, wanted.max.1);
        let (min_z, max_z) = grow(alloc.min.2, alloc.max.2, wanted.min.2, wanted.max.2);
        self.storage.grow(BoundingBox::new(
            (min_x, min_y, min_z),
            (max_x, max_y, max_z),
        ));
        self.set_bounds(wanted);
    }

    fn calculate_bits_per_block(&self) -> usize {
        let palette_size = self.palette.len();
        if palette_size <= 1 {
            2
        } else {
            std::cmp::max(
                (usize::BITS - (palette_size - 1).leading_zeros()) as usize,
                2,
            )
        }
    }

    pub fn merge(&mut self, other: &Region) {
        let combined_bounding_box = self.bbox.union(&other.bbox);
        let new_size = combined_bounding_box.get_dimensions();
        let new_position = combined_bounding_box.min;

        let (new_w, _, new_l) = new_size;
        let new_w = new_w as usize;
        let new_l = new_l as usize;

        let volume = combined_bounding_box.volume() as usize;
        let mut new_blocks =
            try_zeroed_blocks(volume).expect("combined region volume exceeds addressable memory");
        let bg = self.background();
        if bg != 0 {
            new_blocks.fill(bg);
        }

        // Reuse `self.palette` and `self.palette_index` directly instead of
        // building a throwaway HashMap and rebuilding the index afterward.
        let mut other_remap: Vec<u32> = Vec::with_capacity(other.palette.len());
        let mut other_remap_identity = true;
        for (i, block) in other.palette.iter().enumerate() {
            let mapped = if let Some(&existing) = self.palette_index.get(block) {
                existing as u32
            } else {
                let new_idx = self.palette.len();
                self.palette.push(block.clone());
                self.palette_index.insert(block.clone(), new_idx);
                new_idx as u32
            };
            if mapped as usize != i {
                other_remap_identity = false;
            }
            other_remap.push(mapped);
        }
        if self.cached_air_index == u32::MAX {
            self.rebuild_air_index();
        }
        let self_air = self.cached_air_index;
        let other_air_index = other.cached_air_index;
        let disjoint = self.bbox.intersection(&other.bbox).is_none();

        // Rows of `self` keep their palette indices.
        let (cx, cy, cz) = combined_bounding_box.min;
        let new_layer = new_w * new_l;
        let combined_index = |x: i32, y: i32, z: i32| {
            (y - cy) as usize * new_layer + (z - cz) as usize * new_w + (x - cx) as usize
        };
        for (x, y, z, cells) in self.bounded_rows() {
            let dst = combined_index(x, y, z);
            new_blocks[dst..dst + cells.len()].copy_from_slice(&cells);
        }

        // Copy other blocks using remap table, row by row.
        let fast_track = self_air == 0;
        let mut added_non_air = 0usize;
        if disjoint && other_remap_identity && other_air_index == bg {
            for (x, y, z, cells) in other.bounded_rows() {
                let dst = combined_index(x, y, z);
                new_blocks[dst..dst + cells.len()].copy_from_slice(&cells);
            }
            added_non_air = other.non_air_count;
        } else if disjoint {
            for (x, y, z, cells) in other.bounded_rows() {
                let dst = combined_index(x, y, z);
                let out = &mut new_blocks[dst..dst + cells.len()];
                for (slot, &src_idx) in out.iter_mut().zip(cells.iter()) {
                    if src_idx != other_air_index {
                        *slot = other_remap[src_idx as usize];
                    }
                }
            }
            added_non_air = other.non_air_count;
        } else if fast_track {
            for (x, y, z, cells) in other.bounded_rows() {
                let dst = combined_index(x, y, z);
                let out = &mut new_blocks[dst..dst + cells.len()];
                for (slot, &src_idx) in out.iter_mut().zip(cells.iter()) {
                    if src_idx != other_air_index {
                        let mapped = other_remap[src_idx as usize];
                        if mapped != 0 {
                            if *slot == 0 {
                                added_non_air += 1;
                            }
                            *slot = mapped;
                        }
                    }
                }
            }
        } else {
            for (x, y, z, cells) in other.bounded_rows() {
                let dst = combined_index(x, y, z);
                let out = &mut new_blocks[dst..dst + cells.len()];
                for (slot, &src_idx) in out.iter_mut().zip(cells.iter()) {
                    if src_idx != other_air_index {
                        *slot = other_remap[src_idx as usize];
                    }
                }
            }
        }

        // Update storage and bounds without redundant palette/air rebuilds.
        self.position = new_position;
        self.size = new_size;
        self.bbox = combined_bounding_box;
        self.storage = Storage::from_dense(self.bbox.clone(), new_blocks, self.background());

        if fast_track {
            self.non_air_count += added_non_air;
            self.tight_bounds = match (self.tight_bounds.take(), &other.tight_bounds) {
                (Some(a), Some(b)) => Some(a.union(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b.clone()),
                (None, None) => None,
            };
        } else {
            self.rescan_content();
        }

        // Merge entities and block entities
        self.merge_entities(other);
        self.merge_block_entities(other);
    }

    /// Merge `other` as a higher-precedence region. Unlike the general merge,
    /// air cells inside `other`'s allocated portion of its visible content
    /// bounds overwrite lower-precedence blocks, matching composite reads.
    pub(crate) fn merge_with_precedence(&mut self, other: &Region) {
        let visible_bounds = other.get_tight_bounds();
        self.merge(other);

        let Some(bounds) = visible_bounds else {
            return;
        };
        // `merge` sized `self` to cover `other`, so every cell is in range.
        // Write directly and rescan once: clearing cells through `set_block`
        // rescans the whole region whenever a cleared cell is on the edge.
        let air = BlockState::new("minecraft:air".to_string());
        let air_index = self.get_or_insert_in_palette(&air) as u32;
        self.rebuild_air_index();
        for y in bounds.min.1..=bounds.max.1 {
            for z in bounds.min.2..=bounds.max.2 {
                for x in bounds.min.0..=bounds.max.0 {
                    if other
                        .get_block(x, y, z)
                        .is_some_and(|block| block.name == "minecraft:air")
                    {
                        self.storage.set(x, y, z, air_index);
                    }
                }
            }
        }
        self.rescan_content();
    }

    fn merge_entities(&mut self, other: &Region) {
        self.entities.extend(other.entities.iter().cloned());
    }

    fn merge_block_entities(&mut self, other: &Region) {
        self.block_entities.extend(
            other
                .block_entities
                .iter()
                .map(|(pos, be)| (pos, be.clone())),
        );
    }

    pub fn add_entity(&mut self, entity: Entity) {
        self.entities.push(entity);
    }

    /// Tight bounding box of all content (non-air blocks, entities, and block
    /// entities). Entity positions are floored. Returns `None` only if the
    /// region has no blocks, no entities, and no block entities.
    ///
    /// Exporters use this (not `tight_bounds`) to ensure entity and block
    /// entity positions are covered by the region size written to disk —
    /// Litematica filters out entities outside the region bounding box.
    ///
    /// An entity so far away that no reader would accept a file spanning it
    /// does not stretch the box: one stray position in a tiny file must not
    /// make every export allocate and walk millions of empty cells.
    pub fn get_content_bounds(&self) -> Option<BoundingBox> {
        let points = || {
            let floor = |v: f64| v.floor() as i32;
            let entities = self.entities.iter().map(move |entity| {
                let (x, y, z) = entity.position;
                (floor(x), floor(y), floor(z))
            });
            self.block_entities.keys().copied().chain(entities)
        };
        let cover = |bounds: BoundingBox, p: (i32, i32, i32)| {
            BoundingBox::new(
                (bounds.min.0.min(p.0), bounds.min.1.min(p.1), bounds.min.2.min(p.2)),
                (bounds.max.0.max(p.0), bounds.max.1.max(p.1), bounds.max.2.max(p.2)),
            )
        };
        let readable = |bounds: &BoundingBox| {
            let span = |min: i32, max: i32| i64::from(max) - i64::from(min) + 1;
            crate::formats::limits::DecodeLimits::default()
                .check_dimensions((
                    span(bounds.min.0, bounds.max.0),
                    span(bounds.min.1, bounds.max.1),
                    span(bounds.min.2, bounds.max.2),
                ))
                .is_ok()
        };

        let blocks = match &self.tight_bounds {
            Some(bounds) => bounds.clone(),
            None => points().next().map(|p| BoundingBox::new(p, p))?,
        };
        let all = points().fold(blocks.clone(), cover);
        if readable(&all) || !readable(&blocks) {
            return Some(all);
        }
        let near = points()
            .filter(|&p| readable(&cover(blocks.clone(), p)))
            .fold(blocks.clone(), cover);
        Some(if readable(&near) { near } else { blocks })
    }

    pub fn remove_entity(&mut self, index: usize) -> Option<Entity> {
        if index < self.entities.len() {
            Some(self.entities.remove(index))
        } else {
            None
        }
    }

    pub fn add_block_entity(&mut self, block_entity: BlockEntity) {
        self.block_entities
            .insert(block_entity.position, block_entity);
    }

    pub fn remove_block_entity(&mut self, position: (i32, i32, i32)) -> Option<BlockEntity> {
        self.block_entities.remove(&position)
    }

    pub fn to_nbt(&self) -> NbtTag {
        let mut tag = NbtCompound::new();
        tag.insert("Name", NbtTag::String(self.name.clone()));
        tag.insert(
            "Position",
            NbtTag::IntArray(vec![self.position.0, self.position.1, self.position.2]),
        );
        tag.insert(
            "Size",
            NbtTag::IntArray(vec![self.size.0, self.size.1, self.size.2]),
        );

        let mut blocks_tag = NbtCompound::new();
        for (start, y, z, cells) in self.bounded_rows() {
            for (x, &block_index) in (start..).zip(cells.iter()) {
                blocks_tag.insert(
                    format!("{},{},{}", x, y, z),
                    NbtTag::Int(block_index as i32),
                );
            }
        }
        tag.insert("Blocks", NbtTag::Compound(blocks_tag));

        let palette_list = NbtList::from(
            self.palette
                .iter()
                .map(|b| b.to_nbt())
                .collect::<Vec<NbtTag>>(),
        );
        tag.insert("Palette", NbtTag::List(palette_list));

        let entities_list = NbtList::from(
            self.entities
                .iter()
                .map(|e| e.to_nbt())
                .collect::<Vec<NbtTag>>(),
        );
        tag.insert("Entities", NbtTag::List(entities_list));

        let mut block_entities_tag = NbtCompound::new();
        for ((x, y, z), block_entity) in self.block_entities.iter() {
            block_entities_tag.insert(format!("{},{},{}", x, y, z), block_entity.to_nbt());
        }
        tag.insert("BlockEntities", NbtTag::Compound(block_entities_tag));

        NbtTag::Compound(tag)
    }

    pub fn from_nbt(nbt: &NbtCompound) -> Result<Self, String> {
        let name = nbt
            .get::<_, &str>("Name")
            .map_err(|e| format!("Failed to get Region Name: {}", e))?
            .to_string();

        let position = match nbt.get::<_, &NbtTag>("Position") {
            Ok(NbtTag::IntArray(arr)) if arr.len() == 3 => (arr[0], arr[1], arr[2]),
            _ => return Err("Invalid Position tag".to_string()),
        };

        let size = match nbt.get::<_, &NbtTag>("Size") {
            Ok(NbtTag::IntArray(arr)) if arr.len() == 3 => (arr[0], arr[1], arr[2]),
            _ => return Err("Invalid Size tag".to_string()),
        };

        let palette_tag = nbt
            .get::<_, &NbtList>("Palette")
            .map_err(|e| format!("Failed to get Palette: {}", e))?;
        let palette: Vec<BlockState> = palette_tag
            .iter()
            .filter_map(|tag| {
                if let NbtTag::Compound(compound) = tag {
                    BlockState::from_nbt(compound).ok()
                } else {
                    None
                }
            })
            .collect();

        let blocks_tag = nbt
            .get::<_, &NbtCompound>("Blocks")
            .map_err(|e| format!("Failed to get Blocks: {}", e))?;
        let mut blocks = vec![0u32; (size.0 * size.1 * size.2) as usize];
        for (key, value) in blocks_tag.inner() {
            if let NbtTag::Int(index) = value {
                let coords: Vec<i32> = key.split(',').map(|s| s.parse::<i32>().unwrap()).collect();
                if coords.len() == 3 {
                    // Keys are absolute coordinates, as `to_nbt` writes them.
                    let (x, y, z) = (
                        coords[0] - position.0,
                        coords[1] - position.1,
                        coords[2] - position.2,
                    );
                    if (0..size.0).contains(&x)
                        && (0..size.1).contains(&y)
                        && (0..size.2).contains(&z)
                    {
                        blocks[(y * size.0 * size.2 + z * size.0 + x) as usize] = *index as u32;
                    }
                }
            }
        }

        let entities_tag = nbt
            .get::<_, &NbtList>("Entities")
            .map_err(|e| format!("Failed to get Entities: {}", e))?;
        let entities = entities_tag
            .iter()
            .filter_map(|tag| {
                if let NbtTag::Compound(compound) = tag {
                    Entity::from_nbt(compound).ok()
                } else {
                    None
                }
            })
            .collect();

        let block_entities_tag = nbt
            .get::<_, &NbtCompound>("BlockEntities")
            .map_err(|e| format!("Failed to get BlockEntities: {}", e))?;
        let mut block_entities = BlockEntityStore::default();
        for (key, value) in block_entities_tag.inner() {
            if let NbtTag::Compound(be_compound) = value {
                let coords: Vec<i32> = key.split(',').map(|s| s.parse::<i32>().unwrap()).collect();
                if coords.len() == 3 {
                    let block_entity = BlockEntity::from_nbt(be_compound);
                    block_entities.insert((coords[0], coords[1], coords[2]), block_entity);
                }
            }
        }

        let mut region = Region {
            name,
            position,
            size,
            storage: Storage::empty(),
            palette,
            entities,
            block_entities,
            palette_index: FxHashMap::default(),
            bbox: BoundingBox::from_position_and_size(position, size),
            tight_bounds: None,
            cached_air_index: 0,
            non_air_count: 0,
            last_palette_idx: 0,
        };

        region.rebuild_palette_index();
        region.set_storage(position, size, blocks);
        region.rescan_content();

        Ok(region)
    }

    pub fn to_litematic_nbt(&self) -> NbtCompound {
        let mut region_nbt = NbtCompound::new();

        // 1. Position and Size
        region_nbt.insert(
            "Position",
            NbtTag::IntArray(vec![self.position.0, self.position.1, self.position.2]),
        );
        region_nbt.insert(
            "Size",
            NbtTag::IntArray(vec![self.size.0, self.size.1, self.size.2]),
        );

        // 2. BlockStatePalette
        let palette_nbt = NbtList::from(
            self.palette
                .iter()
                .map(|block_state| block_state.to_nbt())
                .collect::<Vec<NbtTag>>(),
        );
        region_nbt.insert("BlockStatePalette", NbtTag::List(palette_nbt));

        // 3. BlockStates (packed long array)
        let block_states = self.create_packed_block_states();
        region_nbt.insert("BlockStates", NbtTag::LongArray(block_states));

        // 4. Entities
        let entities_nbt = NbtList::from(
            self.entities
                .iter()
                .map(|entity| entity.to_nbt())
                .collect::<Vec<NbtTag>>(),
        );
        region_nbt.insert("Entities", NbtTag::List(entities_nbt));

        // 5. TileEntities
        region_nbt.insert("TileEntities", NbtTag::List(NbtList::new()));

        region_nbt
    }

    /// Unpack a Litematica `BlockStates` long array for this region's volume
    /// and palette. Missing longs read as zero; use
    /// [`Self::try_unpack_block_states`] for untrusted input.
    pub fn unpack_block_states(&self, packed_states: &[i64]) -> Vec<u32> {
        let bits_per_block = self.calculate_bits_per_block();
        let volume = self.volume();
        let needed = (volume * bits_per_block).div_ceil(64);
        if packed_states.len() >= needed {
            return Self::unpack_exact(packed_states, bits_per_block, volume);
        }
        let mut padded = packed_states.to_vec();
        padded.resize(needed, 0);
        Self::unpack_exact(&padded, bits_per_block, volume)
    }

    /// Like [`Self::unpack_block_states`], but rejects a long array of the
    /// wrong length for the volume, or cells that reference a missing palette
    /// entry.
    pub fn try_unpack_block_states(&self, packed_states: &[i64]) -> Result<Vec<u32>, String> {
        let bits_per_block = self.calculate_bits_per_block();
        let volume = self.volume();
        let needed = volume
            .checked_mul(bits_per_block)
            .map(|bits| bits.div_ceil(64))
            .ok_or("BlockStates volume overflow")?;
        if packed_states.len() != needed {
            return Err(format!(
                "BlockStates has {} longs, expected {needed} for the region volume",
                packed_states.len()
            ));
        }
        let blocks = Self::unpack_exact(packed_states, bits_per_block, volume);
        let palette_len = self.palette.len();
        if blocks.iter().any(|&b| b as usize >= palette_len) {
            return Err("BlockStates references a missing palette entry".to_string());
        }
        Ok(blocks)
    }

    /// Unpack `volume` cells; `packed_states` must hold at least
    /// `ceil(volume * bits / 64)` longs.
    fn unpack_exact(packed_states: &[i64], bits_per_block: usize, volume: usize) -> Vec<u32> {
        if volume == 0 {
            return Vec::new();
        }
        let mask: u64 = (1u64 << bits_per_block) - 1;
        let mut blocks = vec![0u32; volume];

        match bits_per_block {
            2 => {
                for (cells, &packed) in blocks.chunks_mut(32).zip(packed_states) {
                    let mut p = packed as u64;
                    for cell in cells {
                        *cell = (p & 0x3) as u32;
                        p >>= 2;
                    }
                }
            }
            4 => {
                for (cells, &packed) in blocks.chunks_mut(16).zip(packed_states) {
                    let mut p = packed as u64;
                    for cell in cells {
                        *cell = (p & 0xF) as u32;
                        p >>= 4;
                    }
                }
            }
            8 => {
                for (cells, &packed) in blocks.chunks_mut(8).zip(packed_states) {
                    let mut p = packed as u64;
                    for cell in cells {
                        *cell = (p & 0xFF) as u32;
                        p >>= 8;
                    }
                }
            }
            _ if 64 % bits_per_block == 0 => {
                let per_long = 64 / bits_per_block;
                for (cells, &packed) in blocks.chunks_mut(per_long).zip(packed_states) {
                    let mut p = packed as u64;
                    for cell in cells {
                        *cell = (p & mask) as u32;
                        p >>= bits_per_block;
                    }
                }
            }
            _ => {
                // Streaming bit reader for non-power-of-two widths (3, 5, 6, 7, ...):
                // avoids per-cell multiply/div/mod.
                let bits = bits_per_block as u32;
                let mut long_idx = 0usize;
                let mut bit_pos: u32 = 0;
                let mut cur = packed_states[0] as u64;
                for cell in &mut blocks {
                    let val = if bit_pos + bits <= 64 {
                        let v = (cur >> bit_pos) & mask;
                        bit_pos += bits;
                        if bit_pos == 64 {
                            bit_pos = 0;
                            long_idx += 1;
                            if long_idx < packed_states.len() {
                                cur = packed_states[long_idx] as u64;
                            }
                        }
                        v
                    } else {
                        let low = cur >> bit_pos;
                        let low_bits = 64 - bit_pos;
                        long_idx += 1;
                        cur = packed_states[long_idx] as u64;
                        bit_pos = bits - low_bits;
                        (low | (cur << low_bits)) & mask
                    };
                    *cell = val as u32;
                }
            }
        }

        blocks
    }

    pub(crate) fn create_packed_block_states(&self) -> Vec<i64> {
        let bits_per_block = self.calculate_bits_per_block();
        let blocks = self.dense_blocks();
        let size = blocks.len();
        let expected_len = (size * bits_per_block).div_ceil(64);

        let mut packed_states = vec![0i64; expected_len];
        let mask: u64 = (1u64 << bits_per_block) - 1;

        if 64 % bits_per_block == 0 {
            // Fast path: entries never cross i64 boundaries (bits_per_block = 2, 4, 8, 16, 32)
            let entries_per_long = 64 / bits_per_block;
            for (chunk_idx, chunk) in blocks.chunks(entries_per_long).enumerate() {
                let mut packed: u64 = 0;
                for (i, &block_state) in chunk.iter().enumerate() {
                    packed |= (block_state as u64 & mask) << (i * bits_per_block);
                }
                packed_states[chunk_idx] = packed as i64;
            }
        } else {
            // Slow path: entries may cross i64 boundaries
            for (index, &block_state) in blocks.iter().enumerate() {
                let bit_index = index * bits_per_block;
                let start_long_index = bit_index / 64;
                let end_long_index = (bit_index + bits_per_block - 1) / 64;
                let start_offset = bit_index % 64;
                let value = (block_state as u64) & mask;

                packed_states[start_long_index] |= (value << start_offset) as i64;
                if start_long_index != end_long_index {
                    packed_states[end_long_index] |= (value >> (64 - start_offset)) as i64;
                }
            }
        }

        packed_states
    }

    pub fn get_palette(&self) -> Vec<BlockState> {
        self.palette.clone()
    }

    /// Canonicalize this region's palette without changing any placed block.
    ///
    /// Property order is normalized, unused entries are removed, equivalent
    /// states are deduplicated, air is index zero, and remaining states are
    /// sorted by their canonical block string. Returns `(old_len, new_len,
    /// rewritten_cells)`.
    pub fn canonicalize_palette(&mut self) -> (usize, usize, usize) {
        let old_len = self.palette.len();
        let mut normalized = Vec::with_capacity(old_len);
        for state in &self.palette {
            let mut state = state.clone();
            state
                .properties
                .sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            normalized.push(state);
        }

        let air = BlockState::new("minecraft:air");
        let mut in_use = vec![false; normalized.len()];
        for (_, _, _, cells) in self.bounded_rows() {
            for &index in cells.iter() {
                in_use[index as usize] = true;
            }
        }
        let mut used: Vec<BlockState> = normalized
            .iter()
            .zip(&in_use)
            .filter(|(_, &used)| used)
            .map(|(state, _)| state.clone())
            .collect();
        used.push(air.clone());
        used.sort_by(|a, b| {
            let a_air = a.name == "minecraft:air";
            let b_air = b.name == "minecraft:air";
            b_air
                .cmp(&a_air)
                .then_with(|| a.to_string().cmp(&b.to_string()))
        });
        used.dedup();

        let lookup: FxHashMap<BlockState, u32> = used
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, state)| (state, index as u32))
            .collect();
        // Unused entries map to air: no cell inside the bounds holds them.
        let air_index = lookup[&air];
        let table: Vec<u32> = normalized
            .iter()
            .map(|state| lookup.get(state).copied().unwrap_or(air_index))
            .collect();
        let rewritten: usize = self
            .bounded_rows()
            .map(|(_, _, _, cells)| {
                cells
                    .iter()
                    .filter(|&&index| table[index as usize] != index)
                    .count()
            })
            .sum();
        self.storage
            .map_values(|index| table.get(index as usize).copied().unwrap_or(air_index));
        self.palette = used;
        self.rebuild_palette_index();
        self.rebuild_air_index();
        self.rebuild_non_air_count();
        (old_len, self.palette.len(), rewritten)
    }

    /// Rewrite every palette state through `map`, returning the number of
    /// placed cells whose state changed. Equivalent results are compacted by
    /// [`Region::canonicalize_palette`].
    pub fn transform_palette_states<F>(&mut self, mut map: F) -> usize
    where
        F: FnMut(&BlockState) -> BlockState,
    {
        let next: Vec<BlockState> = self.palette.iter().map(&mut map).collect();
        let changed_indices: Vec<bool> = self
            .palette
            .iter()
            .zip(&next)
            .map(|(before, after)| before != after)
            .collect();
        let changed_cells: usize = self
            .bounded_rows()
            .map(|(_, _, _, cells)| {
                cells
                    .iter()
                    .filter(|&&index| {
                        changed_indices
                            .get(index as usize)
                            .copied()
                            .unwrap_or(false)
                    })
                    .count()
            })
            .sum();
        self.palette = next;
        self.rebuild_palette_index();
        self.rebuild_air_index();
        self.canonicalize_palette();
        changed_cells
    }

    #[cfg(test)]
    pub(crate) fn get_palette_nbt(&self) -> NbtList {
        let mut palette = NbtList::new();
        for block in &self.palette {
            palette.push(block.to_nbt());
        }
        palette
    }

    /// Cells per block state within the region's bounds (air included).
    pub fn count_block_types(&self) -> HashMap<BlockState, usize> {
        let mut per_index = vec![0usize; self.palette.len()];
        for (_, _, _, cells) in self.bounded_rows() {
            for &block_index in cells.iter() {
                per_index[block_index as usize] += 1;
            }
        }
        let mut block_counts = HashMap::new();
        for (block_state, count) in self.palette.iter().zip(per_index) {
            if count > 0 {
                *block_counts.entry(block_state.clone()).or_insert(0) += count;
            }
        }
        block_counts
    }

    pub fn count_blocks(&self) -> usize {
        self.non_air_count
    }

    /// Number of canonical block states currently stored by this region.
    pub fn palette_len(&self) -> usize {
        self.palette.len()
    }

    pub fn get_palette_index(&self, block: &BlockState) -> Option<usize> {
        self.palette.iter().position(|b| b == block)
    }

    // Transformation methods

    /// Flip the region along the X axis
    pub fn flip_x(&mut self) {
        use crate::transforms::{transform_block_state_flip, Axis};

        self.storage.flip_x(&self.bbox);

        // Transform block state properties; only rebuild the reverse index when
        // at least one palette entry actually changed.
        let mut palette_changed = false;
        for block_state in &mut self.palette {
            if !block_state.properties.is_empty() {
                let transformed = transform_block_state_flip(block_state, Axis::X);
                if transformed != *block_state {
                    *block_state = transformed;
                    palette_changed = true;
                }
            }
        }
        if palette_changed {
            self.rebuild_palette_index();
        }
        // A flip permutes cells: the air count is unchanged and the content
        // bounds mirror within the region's bounds.
        self.mirror_tight_bounds(0);

        // Transform block entities — pure position remap, no palette work.
        let max_x = self.bbox.max.0;
        let min_x = self.bbox.min.0;
        self.block_entities
            .remap_positions(|(x, y, z)| (max_x - (x - min_x), y, z));

        // Transform entities
        for entity in &mut self.entities {
            let rel_x = entity.position.0 - self.bbox.min.0 as f64;
            entity.position.0 = self.bbox.max.0 as f64 - rel_x;
        }
    }

    /// `(position, palette index)` for every cell inside the content (tight)
    /// bounds, x fastest, then z, then y. Cells outside the tight bounds are
    /// always air, so they are not visited; air inside is. Rows are walked as slices, with no per-cell coordinate division.
    pub fn content_cells(&self) -> impl Iterator<Item = ((i32, i32, i32), u32)> + '_ {
        self.tight_bounds.clone().into_iter().flat_map(move |b| {
            let (x0, x1) = (b.min.0, b.max.0);
            let z_range = b.min.2..=b.max.2;
            (b.min.1..=b.max.1).flat_map(move |y| {
                z_range.clone().flat_map(move |z| {
                    self.storage.row(y, z, x0, x1).flat_map(move |(start, cells)| {
                        (0..cells.len()).map(move |i| ((start + i as i32, y, z), cells[i]))
                    })
                })
            })
        })
    }

    /// Mirror the cached tight bounds within the region's bounds along `axis`
    /// (0 = x, 1 = y, 2 = z), as a flip does to the content.
    fn mirror_tight_bounds(&mut self, axis: usize) {
        let (lo, hi) = match axis {
            0 => (self.bbox.min.0, self.bbox.max.0),
            1 => (self.bbox.min.1, self.bbox.max.1),
            _ => (self.bbox.min.2, self.bbox.max.2),
        };
        if let Some(bounds) = &mut self.tight_bounds {
            let (min, max) = match axis {
                0 => (&mut bounds.min.0, &mut bounds.max.0),
                1 => (&mut bounds.min.1, &mut bounds.max.1),
                _ => (&mut bounds.min.2, &mut bounds.max.2),
            };
            let (old_min, old_max) = (*min, *max);
            *min = hi - (old_max - lo);
            *max = hi - (old_min - lo);
        }
    }

    /// Flip the region along the Y axis
    pub fn flip_y(&mut self) {
        use crate::transforms::{transform_block_state_flip, Axis};

        self.storage.flip_y(&self.bbox);

        let mut palette_changed = false;
        for block_state in &mut self.palette {
            if !block_state.properties.is_empty() {
                let transformed = transform_block_state_flip(block_state, Axis::Y);
                if transformed != *block_state {
                    *block_state = transformed;
                    palette_changed = true;
                }
            }
        }
        if palette_changed {
            self.rebuild_palette_index();
        }
        // A flip permutes cells: the air count is unchanged and the content
        // bounds mirror within the region's bounds.
        self.mirror_tight_bounds(1);

        let max_y = self.bbox.max.1;
        let min_y = self.bbox.min.1;
        self.block_entities
            .remap_positions(|(x, y, z)| (x, max_y - (y - min_y), z));

        for entity in &mut self.entities {
            let rel_y = entity.position.1 - self.bbox.min.1 as f64;
            entity.position.1 = self.bbox.max.1 as f64 - rel_y;
        }
    }

    /// Flip the region along the Z axis
    pub fn flip_z(&mut self) {
        use crate::transforms::{transform_block_state_flip, Axis};

        self.storage.flip_z(&self.bbox);

        let mut palette_changed = false;
        for block_state in &mut self.palette {
            if !block_state.properties.is_empty() {
                let transformed = transform_block_state_flip(block_state, Axis::Z);
                if transformed != *block_state {
                    *block_state = transformed;
                    palette_changed = true;
                }
            }
        }
        if palette_changed {
            self.rebuild_palette_index();
        }
        // A flip permutes cells: the air count is unchanged and the content
        // bounds mirror within the region's bounds.
        self.mirror_tight_bounds(2);

        let max_z = self.bbox.max.2;
        let min_z = self.bbox.min.2;
        self.block_entities
            .remap_positions(|(x, y, z)| (x, y, max_z - (z - min_z)));

        for entity in &mut self.entities {
            let rel_z = entity.position.2 - self.bbox.min.2 as f64;
            entity.position.2 = self.bbox.max.2 as f64 - rel_z;
        }
    }

    /// Move this region and all attached content by an integer offset.
    pub fn translate(&mut self, dx: i32, dy: i32, dz: i32) -> Result<(), String> {
        let shifted = |value: i32, delta: i32| {
            value
                .checked_add(delta)
                .ok_or_else(|| "Region translation exceeds the i32 coordinate range".to_string())
        };

        let new_position = (
            shifted(self.position.0, dx)?,
            shifted(self.position.1, dy)?,
            shifted(self.position.2, dz)?,
        );
        let storage = self.storage.bounds();
        for corner in [storage.min, storage.max] {
            shifted(corner.0, dx)?;
            shifted(corner.1, dy)?;
            shifted(corner.2, dz)?;
        }
        for &(x, y, z) in self.block_entities.keys() {
            shifted(x, dx)?;
            shifted(y, dy)?;
            shifted(z, dz)?;
        }

        let new_tight_bounds = self
            .tight_bounds
            .as_ref()
            .map(|bounds| {
                Ok::<BoundingBox, String>(BoundingBox::new(
                    (
                        shifted(bounds.min.0, dx)?,
                        shifted(bounds.min.1, dy)?,
                        shifted(bounds.min.2, dz)?,
                    ),
                    (
                        shifted(bounds.max.0, dx)?,
                        shifted(bounds.max.1, dy)?,
                        shifted(bounds.max.2, dz)?,
                    ),
                ))
            })
            .transpose()?;

        self.position = new_position;
        self.tight_bounds = new_tight_bounds;
        self.block_entities
            .remap_positions(|(x, y, z)| (x + dx, y + dy, z + dz));
        for entity in &mut self.entities {
            entity.translate([f64::from(dx), f64::from(dy), f64::from(dz)]);
        }
        self.bbox = BoundingBox::from_position_and_size(self.position, self.size);
        self.storage.translate(dx, dy, dz);
        Ok(())
    }

    /// Rotate the region around the Y axis (horizontal plane)
    /// Degrees must be 90, 180, or 270
    pub fn rotate_y(&mut self, degrees: i32) {
        if degrees % 90 != 0 || degrees == 0 {
            return; // Only support 90-degree rotations
        }

        let normalized_degrees = degrees.rem_euclid(360);
        let rotations = normalized_degrees / 90;

        for _ in 0..rotations {
            if self.rotate_y_90_at(self.position).is_err() {
                return;
            }
        }
    }

    pub(crate) fn rotate_y_90_at(&mut self, position: (i32, i32, i32)) -> Result<(), String> {
        use crate::transforms::{transform_block_state_rotate, Axis};

        // For 90-degree rotation around Y:
        // X and Z swap and dimensions change: (sx, sy, sz) -> (sz, sy, sx)
        // Keep the origin at min corner

        let old_bbox = self.bbox.clone();
        let (old_size_x, size_y, old_size_z) = self.size;

        // New dimensions after rotation
        let new_size = (old_size_z, size_y, old_size_x);
        let new_bbox = BoundingBox::try_from_position_and_size(position, new_size)?;

        // (dx, dy, dz) -> (sz-1-dz, dy, dx). Tile large layers in 16×16 blocks
        // so power-of-two widths avoid L1 cache-set thrashing; small layers fit
        // in L1 directly without tiling overhead.
        let (w, h, l) = (old_size_x as usize, size_y as usize, old_size_z as usize);
        let new_w = l;
        let layer_size = w * l;
        let mut new_blocks = try_zeroed_blocks(layer_size * h)?;
        let old_storage = std::mem::replace(&mut self.storage, Storage::empty());
        let old_cells = old_storage.dense(&self.bbox);
        if layer_size <= 4096 {
            let mut src = 0;
            for dy in 0..h {
                let layer = dy * layer_size;
                for dz in 0..l {
                    let column = layer + (l - 1 - dz);
                    for (dx, &block) in old_cells[src..src + w].iter().enumerate() {
                        new_blocks[column + dx * new_w] = block;
                    }
                    src += w;
                }
            }
        } else {
            const TILE: usize = 16;
            for dy in 0..h {
                let src_layer = &old_cells[dy * layer_size..(dy + 1) * layer_size];
                let dst_layer = &mut new_blocks[dy * layer_size..(dy + 1) * layer_size];
                for dz0 in (0..l).step_by(TILE) {
                    let dz1 = (dz0 + TILE).min(l);
                    for dx0 in (0..w).step_by(TILE) {
                        let dx1 = (dx0 + TILE).min(w);
                        for dz in dz0..dz1 {
                            let dst_col = l - 1 - dz;
                            let src_row = &src_layer[dz * w + dx0..dz * w + dx1];
                            for (k, &block) in src_row.iter().enumerate() {
                                dst_layer[(dx0 + k) * new_w + dst_col] = block;
                            }
                        }
                    }
                }
            }
        }
        let new_tight = self.tight_bounds.as_ref().map(|b| {
            let map = |x: i32, z: i32| {
                (
                    new_bbox.min.0 + (old_size_z - 1 - (z - old_bbox.min.2)),
                    new_bbox.min.2 + (x - old_bbox.min.0),
                )
            };
            let ((ax, az), (bx, bz)) = (map(b.min.0, b.min.2), map(b.max.0, b.max.2));
            BoundingBox::new((ax.min(bx), b.min.1, az.min(bz)), (ax.max(bx), b.max.1, az.max(bz)))
        });

        let mut palette_changed = false;
        for block_state in &mut self.palette {
            if !block_state.properties.is_empty() {
                let transformed = transform_block_state_rotate(block_state, Axis::Y, 90);
                if transformed != *block_state {
                    *block_state = transformed;
                    palette_changed = true;
                }
            }
        }

        let new_bbox_clone = new_bbox.clone();

        self.position = new_bbox.to_position_and_size().0;
        self.size = new_bbox.to_position_and_size().1;
        drop(old_cells);
        self.bbox = new_bbox;
        self.storage = Storage::from_dense(self.bbox.clone(), new_blocks, self.background());
        if palette_changed {
            self.rebuild_palette_index();
        }
        // A rotation permutes cells: the air count is unchanged.
        self.tight_bounds = new_tight;

        // Transform block entities — pure position remap.
        let old_min_x = old_bbox.min.0;
        let old_min_z = old_bbox.min.2;
        let new_min_x = new_bbox_clone.min.0;
        let new_min_z = new_bbox_clone.min.2;
        let osize_z = old_size_z;
        self.block_entities.remap_positions(move |(x, y, z)| {
            let rel_x = x - old_min_x;
            let rel_z = z - old_min_z;
            let new_rel_x = osize_z - 1 - rel_z;
            let new_rel_z = rel_x;
            (new_min_x + new_rel_x, y, new_min_z + new_rel_z)
        });

        // Transform entities
        for entity in &mut self.entities {
            let rel_x = entity.position.0 - old_bbox.min.0 as f64;
            let rel_z = entity.position.2 - old_bbox.min.2 as f64;
            let new_rel_x = old_size_z as f64 - 1.0 - rel_z;
            let new_rel_z = rel_x;
            entity.position.0 = new_bbox_clone.min.0 as f64 + new_rel_x;
            entity.position.2 = new_bbox_clone.min.2 as f64 + new_rel_z;
        }
        Ok(())
    }

    /// Rotate the region around the X axis
    /// Degrees must be 90, 180, or 270
    pub fn rotate_x(&mut self, degrees: i32) {
        if degrees % 90 != 0 || degrees == 0 {
            return;
        }

        let normalized_degrees = degrees.rem_euclid(360);
        let rotations = normalized_degrees / 90;

        for _ in 0..rotations {
            if self.rotate_x_90_at(self.position).is_err() {
                return;
            }
        }
    }

    pub(crate) fn rotate_x_90_at(&mut self, position: (i32, i32, i32)) -> Result<(), String> {
        use crate::transforms::{transform_block_state_rotate, Axis};

        let old_bbox = self.bbox.clone();
        let (size_x, old_size_y, old_size_z) = self.size;

        // New dimensions after rotation around X
        let new_size = (size_x, old_size_z, old_size_y);
        let new_bbox = BoundingBox::try_from_position_and_size(position, new_size)?;

        // (dx, dy, dz) -> (dx, sz-1-dz, dy): x-rows stay contiguous.
        let (w, h, l) = (size_x as usize, old_size_y as usize, old_size_z as usize);
        let new_l = h;
        let mut new_blocks = try_zeroed_blocks(w * h * l)?;
        let old_storage = std::mem::replace(&mut self.storage, Storage::empty());
        let old_cells = old_storage.dense(&self.bbox);
        let mut src = 0;
        for dy in 0..h {
            for dz in 0..l {
                let dst = dy * w + (l - 1 - dz) * w * new_l;
                new_blocks[dst..dst + w].copy_from_slice(&old_cells[src..src + w]);
                src += w;
            }
        }
        let new_tight = self.tight_bounds.as_ref().map(|b| {
            let map = |y: i32, z: i32| {
                (
                    new_bbox.min.1 + (old_size_z - 1 - (z - old_bbox.min.2)),
                    new_bbox.min.2 + (y - old_bbox.min.1),
                )
            };
            let ((ay, az), (by, bz)) = (map(b.min.1, b.min.2), map(b.max.1, b.max.2));
            BoundingBox::new((b.min.0, ay.min(by), az.min(bz)), (b.max.0, ay.max(by), az.max(bz)))
        });

        let mut new_palette = Vec::with_capacity(self.palette.len());
        for block_state in &self.palette {
            new_palette.push(transform_block_state_rotate(block_state, Axis::X, 90));
        }

        let new_bbox_clone = new_bbox.clone();

        self.position = new_bbox.to_position_and_size().0;
        self.size = new_bbox.to_position_and_size().1;
        self.palette = new_palette;
        drop(old_cells);
        self.set_storage(self.position, self.size, new_blocks);
        self.rebuild_palette_index();
        self.rebuild_air_index();
        // A rotation permutes cells: the air count is unchanged.
        self.tight_bounds = new_tight;

        let old_min_y = old_bbox.min.1;
        let old_min_z = old_bbox.min.2;
        let new_min_y = new_bbox_clone.min.1;
        let new_min_z = new_bbox_clone.min.2;
        let osize_z = old_size_z;
        self.block_entities.remap_positions(move |(x, y, z)| {
            let rel_y = y - old_min_y;
            let rel_z = z - old_min_z;
            let new_rel_y = osize_z - 1 - rel_z;
            let new_rel_z = rel_y;
            (x, new_min_y + new_rel_y, new_min_z + new_rel_z)
        });

        for entity in &mut self.entities {
            let rel_y = entity.position.1 - old_bbox.min.1 as f64;
            let rel_z = entity.position.2 - old_bbox.min.2 as f64;
            let new_rel_y = old_size_z as f64 - 1.0 - rel_z;
            let new_rel_z = rel_y;
            entity.position.1 = new_bbox_clone.min.1 as f64 + new_rel_y;
            entity.position.2 = new_bbox_clone.min.2 as f64 + new_rel_z;
        }
        Ok(())
    }

    /// Rotate the region around the Z axis
    /// Degrees must be 90, 180, or 270
    pub fn rotate_z(&mut self, degrees: i32) {
        if degrees % 90 != 0 || degrees == 0 {
            return;
        }

        let normalized_degrees = degrees.rem_euclid(360);
        let rotations = normalized_degrees / 90;

        for _ in 0..rotations {
            if self.rotate_z_90_at(self.position).is_err() {
                return;
            }
        }
    }

    pub(crate) fn rotate_z_90_at(&mut self, position: (i32, i32, i32)) -> Result<(), String> {
        use crate::transforms::{transform_block_state_rotate, Axis};

        let old_bbox = self.bbox.clone();
        let (old_size_x, old_size_y, size_z) = self.size;

        // New dimensions after rotation around Z
        let new_size = (old_size_y, old_size_x, size_z);
        let new_bbox = BoundingBox::try_from_position_and_size(position, new_size)?;

        // (dx, dy, dz) -> (sy-1-dy, dx, dz).
        let (w, h, l) = (old_size_x as usize, old_size_y as usize, size_z as usize);
        let (new_w, new_l) = (h, l);
        let mut new_blocks = try_zeroed_blocks(w * h * l)?;
        let old_storage = std::mem::replace(&mut self.storage, Storage::empty());
        let old_cells = old_storage.dense(&self.bbox);
        let mut src = 0;
        for dy in 0..h {
            for dz in 0..l {
                let base = (h - 1 - dy) + dz * new_w;
                for (dx, &block) in old_cells[src..src + w].iter().enumerate() {
                    new_blocks[base + dx * new_w * new_l] = block;
                }
                src += w;
            }
        }
        let new_tight = self.tight_bounds.as_ref().map(|b| {
            let map = |x: i32, y: i32| {
                (
                    new_bbox.min.0 + (old_size_y - 1 - (y - old_bbox.min.1)),
                    new_bbox.min.1 + (x - old_bbox.min.0),
                )
            };
            let ((ax, ay), (bx, by)) = (map(b.min.0, b.min.1), map(b.max.0, b.max.1));
            BoundingBox::new((ax.min(bx), ay.min(by), b.min.2), (ax.max(bx), ay.max(by), b.max.2))
        });

        let mut new_palette = Vec::with_capacity(self.palette.len());
        for block_state in &self.palette {
            new_palette.push(transform_block_state_rotate(block_state, Axis::Z, 90));
        }

        let new_bbox_clone = new_bbox.clone();

        self.position = new_bbox.to_position_and_size().0;
        self.size = new_bbox.to_position_and_size().1;
        self.palette = new_palette;
        drop(old_cells);
        self.set_storage(self.position, self.size, new_blocks);
        self.rebuild_palette_index();
        self.rebuild_air_index();
        // A rotation permutes cells: the air count is unchanged.
        self.tight_bounds = new_tight;

        let old_min_x = old_bbox.min.0;
        let old_min_y = old_bbox.min.1;
        let new_min_x = new_bbox_clone.min.0;
        let new_min_y = new_bbox_clone.min.1;
        let osize_y = old_size_y;
        self.block_entities.remap_positions(move |(x, y, z)| {
            let rel_x = x - old_min_x;
            let rel_y = y - old_min_y;
            let new_rel_x = osize_y - 1 - rel_y;
            let new_rel_y = rel_x;
            (new_min_x + new_rel_x, new_min_y + new_rel_y, z)
        });

        for entity in &mut self.entities {
            let rel_x = entity.position.0 - old_bbox.min.0 as f64;
            let rel_y = entity.position.1 - old_bbox.min.1 as f64;
            let new_rel_x = old_size_y as f64 - 1.0 - rel_y;
            let new_rel_y = rel_x;
            entity.position.0 = new_bbox_clone.min.0 as f64 + new_rel_x;
            entity.position.1 = new_bbox_clone.min.1 as f64 + new_rel_y;
        }
        Ok(())
    }

    // ── Fast-path methods for Python binding performance ──

    /// Look up or insert a block in the palette by name only (no properties).
    /// Checks the 1-entry MRU slot first, then scans the palette linearly
    /// (palettes are typically 2-20 entries).
    #[inline]
    pub fn get_or_insert_palette_by_name(&mut self, name: &str) -> usize {
        if let Some(last) = self.palette.get(self.last_palette_idx) {
            if last.name == name && last.properties.is_empty() {
                return self.last_palette_idx;
            }
        }
        // Linear scan is faster than HashMap for small palettes
        for (i, bs) in self.palette.iter().enumerate() {
            if bs.name == name && bs.properties.is_empty() {
                self.last_palette_idx = i;
                return i;
            }
        }
        // Not found — insert new entry
        let index = self.palette.len();
        let block = BlockState::new(name.to_string());
        self.palette_index.insert(block.clone(), index);
        self.palette.push(block);
        self.last_palette_idx = index;
        index
    }

    /// Look up or insert a block in the palette by full BlockState
    /// (id + properties). Delegates to [`Self::get_or_insert_in_palette`].
    #[inline]
    pub fn get_or_insert_palette_by_state(&mut self, state: &BlockState) -> usize {
        self.get_or_insert_in_palette(state)
    }

    /// Copy the cells of `src` inside `clip` into this region, translated by
    /// `offset`, skipping cells covered by any of `shadows` (higher-precedence
    /// layers) and cells whose state is in `excluded`.
    ///
    /// Every written cell takes the source state, air included, and its block
    /// entity: the destination's previous block entity is dropped and the
    /// source's (if any) is copied. `clip` must lie inside `src`'s allocation
    /// and its translation must fit in `i32`.
    ///
    /// Works on whole x-rows: the source palette is remapped once (lazily, so
    /// unused source states never enter this palette), the air count and
    /// tight bounds are maintained incrementally, and block entities are
    /// handled in one pass each instead of per cell.
    pub(crate) fn stamp_from(
        &mut self,
        src: &Region,
        clip: &BoundingBox,
        offset: (i64, i64, i64),
        excluded: &[BlockState],
        shadows: &[BoundingBox],
    ) {
        const UNRESOLVED: u32 = u32::MAX;
        const SKIP: u32 = u32::MAX - 1;
        let translate = |p: (i32, i32, i32)| {
            (
                (p.0 as i64 + offset.0) as i32,
                (p.1 as i64 + offset.1) as i32,
                (p.2 as i64 + offset.2) as i32,
            )
        };
        let shadowed = |p: (i32, i32, i32)| shadows.iter().any(|s| s.contains(p));

        let dest_min = translate(clip.min);
        self.recenter_if_empty_unit(dest_min);
        self.ensure_bounds(dest_min, translate(clip.max));
        if self.cached_air_index == u32::MAX {
            // Keep air comparisons meaningful if the source writes air.
            self.get_or_insert_in_palette(&BlockState::new("minecraft:air".to_string()));
            self.rebuild_air_index();
        }
        let air = self.cached_air_index;
        let old_bounds = self.tight_bounds.clone();
        let on_old_edge = |(x, y, z): (i32, i32, i32)| {
            old_bounds.as_ref().is_some_and(|b| {
                x == b.min.0 || x == b.max.0 || y == b.min.1 || y == b.max.1 || z == b.min.2
                    || z == b.max.2
            })
        };

        let mut remap = vec![UNRESOLVED; src.palette.len()];
        let dst_was_empty = self.non_air_count == 0;
        let fast_empty_stamp = dst_was_empty && excluded.is_empty();
        let mut air_delta: i64 = 0;
        let mut cleared_edge = false;
        let mut added: Option<BoundingBox> = None;
        let mut intervals: Vec<(i32, i32)> = Vec::new();
        let mut next_intervals: Vec<(i32, i32)> = Vec::new();

        #[cold]
        #[inline(never)]
        fn resolve_state(
            block: &BlockState,
            palette: &mut Vec<BlockState>,
            palette_index: &mut FxHashMap<BlockState, usize>,
            last_palette_idx: &mut usize,
            excluded: &[BlockState],
        ) -> u32 {
            if excluded.contains(block) {
                SKIP
            } else {
                let idx = match palette_index.get(block) {
                    Some(&index) => index,
                    None => {
                        let index = palette.len();
                        palette.push(block.clone());
                        palette_index.insert(block.clone(), index);
                        index
                    }
                };
                *last_palette_idx = idx;
                idx as u32
            }
        }

        let storage = &mut self.storage;
        let palette = &mut self.palette;
        let palette_index = &mut self.palette_index;
        let last_palette_idx = &mut self.last_palette_idx;

        for y in clip.min.1..=clip.max.1 {
            for z in clip.min.2..=clip.max.2 {
                // x-intervals of this row not owned by a higher layer.
                intervals.clear();
                intervals.push((clip.min.0, clip.max.0));
                for s in shadows {
                    if y < s.min.1 || y > s.max.1 || z < s.min.2 || z > s.max.2 {
                        continue;
                    }
                    next_intervals.clear();
                    for &(a, b) in &intervals {
                        if s.max.0 < a || s.min.0 > b {
                            next_intervals.push((a, b));
                            continue;
                        }
                        if a < s.min.0 {
                            next_intervals.push((a, s.min.0 - 1));
                        }
                        if b > s.max.0 {
                            next_intervals.push((s.max.0 + 1, b));
                        }
                    }
                    std::mem::swap(&mut intervals, &mut next_intervals);
                }

                for &(x0, x1) in &intervals {
                    let (dx0, dy, dz) = translate((x0, y, z));
                    let (mut lo, mut hi) = (usize::MAX, 0usize);
                    for (src_seg_x, src_cells) in src.storage.row(y, z, x0, x1) {
                        let seg_dx0 = dx0 + (src_seg_x - x0);
                        let seg_dx1 = seg_dx0 + src_cells.len() as i32 - 1;
                        storage.row_mut(dy, dz, seg_dx0, seg_dx1, |dst_seg_x, dst_cells| {
                            let src_off = (dst_seg_x - seg_dx0) as usize;
                            let src_slice = &src_cells[src_off..src_off + dst_cells.len()];
                            let col_base = (dst_seg_x - dx0) as usize;
                            if fast_empty_stamp {
                                for (j, (cell, &state)) in
                                    dst_cells.iter_mut().zip(src_slice).enumerate()
                                {
                                    let state = state as usize;
                                    let mut mapped = remap[state];
                                    if mapped == UNRESOLVED {
                                        mapped = resolve_state(
                                            &src.palette[state],
                                            palette,
                                            palette_index,
                                            last_palette_idx,
                                            excluded,
                                        );
                                        remap[state] = mapped;
                                    }
                                    *cell = mapped;
                                    if mapped != air {
                                        air_delta += 1;
                                        let col = col_base + j;
                                        if col < lo {
                                            lo = col;
                                        }
                                        if col > hi {
                                            hi = col;
                                        }
                                    }
                                }
                            } else {
                                for (j, (cell, &state)) in
                                    dst_cells.iter_mut().zip(src_slice).enumerate()
                                {
                                    let state = state as usize;
                                    let mut mapped = remap[state];
                                    if mapped == UNRESOLVED {
                                        mapped = resolve_state(
                                            &src.palette[state],
                                            palette,
                                            palette_index,
                                            last_palette_idx,
                                            excluded,
                                        );
                                        remap[state] = mapped;
                                    }
                                    if mapped == SKIP {
                                        continue;
                                    }
                                    let col = col_base + j;
                                    let old = std::mem::replace(cell, mapped);
                                    if mapped == air {
                                        if old != air {
                                            air_delta -= 1;
                                            cleared_edge |= on_old_edge((dx0 + col as i32, dy, dz));
                                        }
                                    } else {
                                        if old == air {
                                            air_delta += 1;
                                        }
                                        lo = lo.min(col);
                                        hi = hi.max(col);
                                    }
                                }
                            }
                        });
                    }
                    if lo <= hi {
                        let row = BoundingBox::new(
                            (dx0 + lo as i32, dy, dz),
                            (dx0 + hi as i32, dy, dz),
                        );
                        added = Some(match added {
                            Some(bounds) => bounds.union(&row),
                            None => row,
                        });
                    }
                }
            }
        }

        self.non_air_count = (self.non_air_count as i64 + air_delta) as usize;
        if cleared_edge {
            // A cleared cell on the old edge may shrink the bounds.
            self.rescan_content();
        } else if let Some(added) = added {
            self.tight_bounds = Some(match self.tight_bounds.take() {
                Some(bounds) => bounds.union(&added),
                None => added,
            });
        }

        // Block entities: drop the destination's at every written cell, then
        // copy the source's.
        let written_from = |src_pos: (i32, i32, i32)| {
            clip.contains(src_pos)
                && !shadowed(src_pos)
                && remap[src.storage.get(src_pos.0, src_pos.1, src_pos.2) as usize] != SKIP
        };
        if !self.block_entities.is_empty() {
            self.block_entities.retain(|(x, y, z), _| {
                let src_pos = (
                    x as i64 - offset.0,
                    y as i64 - offset.1,
                    z as i64 - offset.2,
                );
                let in_range = |v: i64| v >= i32::MIN as i64 && v <= i32::MAX as i64;
                !(in_range(src_pos.0)
                    && in_range(src_pos.1)
                    && in_range(src_pos.2)
                    && written_from((src_pos.0 as i32, src_pos.1 as i32, src_pos.2 as i32)))
            });
        }
        for (pos, block_entity) in src.block_entities.iter() {
            if written_from(pos) {
                let dest = translate(pos);
                let mut copied = block_entity.clone();
                copied.position = dest;
                self.block_entities.set(dest, copied);
            }
        }
    }

    /// Write one palette index at many positions, all inside the allocation.
    pub(crate) fn fill_positions(&mut self, palette_index: usize, positions: &[(i32, i32, i32)]) {
        let palette_index = palette_index as u32;
        self.fill_cells(positions.iter().map(|&position| (position, palette_index)));
    }

    /// Write `(position, palette index)` cells, all inside the allocation.
    ///
    /// The air count and tight bounds are maintained in bulk: clearing cells
    /// rescans at most once (only if a cleared cell was on the old edge, or
    /// the same batch also wrote blocks), instead of once per edge cell as
    /// repeated single writes would.
    pub(crate) fn fill_cells(&mut self, cells: impl IntoIterator<Item = ((i32, i32, i32), u32)>) {
        let air = self.cached_air_index;
        let old_bounds = self.tight_bounds.clone();
        let mut air_delta: i64 = 0;
        let mut cleared = false;
        let mut cleared_edge = false;
        let mut added: Option<BoundingBox> = None;
        for ((x, y, z), palette_index) in cells {
            let old = self.storage.set(x, y, z, palette_index);
            if palette_index == air {
                if old != air {
                    air_delta -= 1;
                    cleared = true;
                    cleared_edge |= old_bounds.as_ref().is_some_and(|b| {
                        x == b.min.0 || x == b.max.0 || y == b.min.1 || y == b.max.1 || z == b.min.2
                            || z == b.max.2
                    });
                }
            } else {
                if old == air {
                    air_delta += 1;
                }
                added = Some(match added {
                    Some(b) => BoundingBox::new(
                        (b.min.0.min(x), b.min.1.min(y), b.min.2.min(z)),
                        (b.max.0.max(x), b.max.1.max(y), b.max.2.max(z)),
                    ),
                    None => BoundingBox::new((x, y, z), (x, y, z)),
                });
            }
        }
        self.non_air_count = (self.non_air_count as i64 + air_delta) as usize;
        if cleared_edge || (cleared && added.is_some()) {
            self.rescan_content();
        } else if let Some(added) = added {
            self.tight_bounds = Some(match self.tight_bounds.take() {
                Some(bounds) => bounds.union(&added),
                None => added,
            });
        }
    }

    /// Direct array write with air-count and tight-bounds bookkeeping.
    /// Caller must ensure (x, y, z) is within region bounds.
    #[inline(always)]
    pub fn set_block_at_index_unchecked(&mut self, palette_index: usize, x: i32, y: i32, z: i32) {
        let palette_index = palette_index as u32;
        let old_palette_index = self.storage.set(x, y, z, palette_index);

        let old_is_air = old_palette_index == self.cached_air_index;
        let new_is_air = palette_index == self.cached_air_index;
        if old_is_air && !new_is_air {
            self.non_air_count += 1;
        } else if !old_is_air && new_is_air {
            self.non_air_count -= 1;
            self.shrink_tight_bounds_after_removal(x, y, z);
        }

        if !new_is_air {
            self.update_tight_bounds(x, y, z);
        }
    }

    /// Get the block name at a position without cloning anything.
    /// Returns None if out of bounds or if the block is air.
    #[inline]
    pub fn get_block_name(&self, x: i32, y: i32, z: i32) -> Option<&str> {
        if !self.is_in_region(x, y, z) {
            return None;
        }
        self.palette
            .get(self.storage.get(x, y, z) as usize)
            .map(|bs| bs.name.as_str())
    }

    /// Fill a rectangular region with a single palette index.
    /// Uses row-level `fill()` for maximum throughput.
    /// Caller must ensure min/max are within region bounds and palette_index is valid.
    pub fn fill_uniform(
        &mut self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        palette_index: usize,
    ) {
        let palette_index = palette_index as u32;
        let new_is_air = palette_index == self.cached_air_index;

        // Whole-region fills know the final count and bounds without reading
        // the previous contents. This is the common path for newly-created
        // cuboids and turns the operation into one contiguous slice fill.
        let storage = self.storage.bounds();
        if min == storage.min && max == storage.max && *storage == self.bbox {
            self.storage.fill(palette_index);
            if new_is_air {
                self.non_air_count = 0;
                self.tight_bounds = None;
            } else {
                self.non_air_count = self.bbox.volume() as usize;
                self.tight_bounds = Some(self.bbox.clone());
            }
            return;
        }

        let air = self.cached_air_index;
        let mut air_delta: i64 = 0;
        for y in min.1..=max.1 {
            for z in min.2..=max.2 {
                self.storage.row_mut(y, z, min.0, max.0, |_, cells| {
                    // Air cells being replaced, counted before the fill.
                    let was_air = cells.iter().filter(|&&old| old == air).count() as i64;
                    air_delta += if new_is_air {
                        was_air - cells.len() as i64
                    } else {
                        was_air
                    };
                    cells.fill(palette_index);
                });
            }
        }

        // Batch update non_air_count
        self.non_air_count = (self.non_air_count as i64 + air_delta) as usize;

        // Update tight bounds once for the entire fill. A bulk clear may remove
        // several faces at once, so one post-write scan is both simpler and far
        // cheaper than repairing the cache for every cleared cell.
        if !new_is_air {
            self.update_tight_bounds(min.0, min.1, min.2);
            self.update_tight_bounds(max.0, max.1, max.2);
        } else if air_delta < 0 {
            self.rebuild_tight_bounds();
        }
    }

    #[inline]
    pub(crate) fn cached_air_index(&self) -> u32 {
        self.cached_air_index
    }

    #[inline]
    pub(crate) fn is_fresh_empty(&self) -> bool {
        self.non_air_count == 0 && self.tight_bounds.is_none()
    }

    #[inline]
    #[allow(clippy::type_complexity)]
    pub(crate) fn chunked_grid_info(&self) -> Option<((i32, i32, i32), (usize, usize, usize))> {
        self.storage.chunked_grid_info()
    }

    /// Bulk-fill a box `[min..=max]` inside bounds with a pre-resolved palette index.
    /// Returns `true` if any previously non-air cell was cleared to air.
    pub(crate) fn bulk_fill_box_uniform(
        &mut self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        palette_index: u32,
        assume_all_air: bool,
        allowed_existing: Option<&[bool]>,
    ) -> bool {
        let (delta, cleared, written_box) = self.storage.fill_box_uniform(
            min,
            max,
            palette_index,
            self.cached_air_index,
            assume_all_air,
            allowed_existing,
        );
        self.non_air_count = (self.non_air_count as i64 + delta) as usize;
        if let Some(b) = written_box {
            self.tight_bounds = Some(match self.tight_bounds.take() {
                Some(existing) => existing.union(&b),
                None => b,
            });
        }
        cleared
    }

    /// Directly adopt an aligned 16³ chunk buffer into a fresh chunked region.
    pub(crate) fn bulk_write_aligned_chunk_fresh(
        &mut self,
        cx: usize,
        cy: usize,
        cz: usize,
        cells: Box<[u32; 4096]>,
        non_air: usize,
        local_bounds: Option<BoundingBox>,
    ) {
        self.storage.set_aligned_chunk_cells(cx, cy, cz, cells);
        self.non_air_count += non_air;
        if let Some(b) = local_bounds {
            self.tight_bounds = Some(match self.tight_bounds.take() {
                Some(existing) => existing.union(&b),
                None => b,
            });
        }
    }

    /// Directly set an aligned, completely in-bounds 16³ chunk to a uniform palette index
    /// in a fresh chunked region.
    pub(crate) fn bulk_set_aligned_chunk_uniform_fresh(
        &mut self,
        cx: usize,
        cy: usize,
        cz: usize,
        palette_index: u32,
        chunk_min: (i32, i32, i32),
    ) {
        if palette_index == self.cached_air_index {
            return;
        }
        self.storage
            .set_aligned_chunk_uniform(cx, cy, cz, palette_index);
        self.non_air_count += 4096;
        let b = BoundingBox::new(
            chunk_min,
            (chunk_min.0 + 15, chunk_min.1 + 15, chunk_min.2 + 15),
        );
        self.tight_bounds = Some(match self.tight_bounds.take() {
            Some(existing) => existing.union(&b),
            None => b,
        });
    }

    /// Bulk-write a contiguous X row starting at `(x0, y, z)`, skipping `sentinel`.
    /// Returns `true` if any previously non-air cell was cleared to air.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bulk_write_row(
        &mut self,
        y: i32,
        z: i32,
        x0: i32,
        src: &[u32],
        sentinel: u32,
        assume_all_air: bool,
        allowed_existing: Option<&[bool]>,
    ) -> bool {
        let (delta, cleared, span) = self.storage.write_row_masked(
            y,
            z,
            x0,
            src,
            sentinel,
            self.cached_air_index,
            assume_all_air,
            allowed_existing,
        );
        self.non_air_count = (self.non_air_count as i64 + delta) as usize;
        if let Some((min_x, max_x)) = span {
            self.update_tight_bounds(min_x, y, z);
            if max_x != min_x {
                self.update_tight_bounds(max_x, y, z);
            }
        }
        cleared
    }

    /// Finalize bulk writes: if any previously non-air block was cleared to air,
    /// rescan tight bounds once.
    pub(crate) fn finish_bulk_write(&mut self, cleared_any_non_air: bool) {
        if cleared_any_non_air {
            self.rescan_content();
        }
    }

    /// Compute the tight inclusive `[min, max]` bounds of all non-air blocks
    /// (per [`crate::universal_schematic::is_air`]) without allocating a point list.
    pub(crate) fn solid_non_air_bounds(&self) -> Option<([i32; 3], [i32; 3])> {
        if self.non_air_count == 0 {
            return None;
        }
        let has_extra_air = self.palette.iter().enumerate().any(|(i, b)| {
            i as u32 != self.cached_air_index && crate::universal_schematic::is_air(b.name.as_str())
        });
        if !has_extra_air {
            let b = self.tight_bounds.as_ref()?;
            return Some(([b.min.0, b.min.1, b.min.2], [b.max.0, b.max.1, b.max.2]));
        }
        let is_solid: Vec<bool> = self
            .palette
            .iter()
            .map(|b| !crate::universal_schematic::is_air(b.name.as_str()))
            .collect();
        let scan = self.tight_bounds.as_ref().unwrap_or(&self.bbox);
        let mut min = [i32::MAX; 3];
        let mut max = [i32::MIN; 3];
        let mut found = false;
        for y in scan.min.1..=scan.max.1 {
            for z in scan.min.2..=scan.max.2 {
                for (seg_x, cells) in self.storage.row(y, z, scan.min.0, scan.max.0) {
                    for (i, &idx) in cells.iter().enumerate() {
                        if is_solid.get(idx as usize).copied().unwrap_or(false) {
                            let x = seg_x + i as i32;
                            min[0] = min[0].min(x);
                            min[1] = min[1].min(y);
                            min[2] = min[2].min(z);
                            max[0] = max[0].max(x);
                            max[1] = max[1].max(y);
                            max[2] = max[2].max(z);
                            found = true;
                        }
                    }
                }
            }
        }
        found.then_some((min, max))
    }

    /// Stamp all non-air blocks (per [`crate::universal_schematic::is_air`])
    /// into a flat `mask[ix + dims[0] * (iz + dims[2] * iy)]` rooted at `orig`.
    pub(crate) fn stamp_solid_mask(&self, orig: [i32; 3], dims: [usize; 3], mask: &mut [bool]) {
        if self.non_air_count == 0 {
            return;
        }
        let is_solid: Vec<bool> = self
            .palette
            .iter()
            .map(|b| !crate::universal_schematic::is_air(b.name.as_str()))
            .collect();
        let air = self.cached_air_index;
        let simple_air_only = is_solid
            .iter()
            .enumerate()
            .all(|(i, &s)| s == (i as u32 != air));
        let scan = self.tight_bounds.as_ref().unwrap_or(&self.bbox);
        let [nx, _, nz] = dims;
        for y in scan.min.1..=scan.max.1 {
            let iy = (y - orig[1]) as usize;
            let y_base = nx * nz * iy;
            for z in scan.min.2..=scan.max.2 {
                let iz = (z - orig[2]) as usize;
                let row_base = y_base + nx * iz;
                for (seg_x, cells) in self.storage.row(y, z, scan.min.0, scan.max.0) {
                    let x_off = (seg_x - orig[0]) as usize;
                    let dst = &mut mask[row_base + x_off..row_base + x_off + cells.len()];
                    if simple_air_only {
                        for (m, &idx) in dst.iter_mut().zip(cells.iter()) {
                            if idx != air {
                                *m = true;
                            }
                        }
                    } else {
                        for (m, &idx) in dst.iter_mut().zip(cells.iter()) {
                            if is_solid.get(idx as usize).copied().unwrap_or(false) {
                                *m = true;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BlockState;

    // Litematica's EXACT continuous-stream packing (LitematicaBitArray.setAt) — the
    // on-disk BlockStates format. Proves nucleation's unpack_block_states reads a
    // genuine Litematica long array byte-for-byte, for EVERY bit width including the
    // power-of-two widths that use the "fast path".
    fn litematica_pack(values: &[usize], bits: usize) -> Vec<i64> {
        let len = (values.len() * bits).div_ceil(64).max(1);
        let mut longs = vec![0i64; len];
        let mask = (1u64 << bits) - 1;
        for (i, &v) in values.iter().enumerate() {
            let start_offset = i * bits;
            let start_arr = start_offset >> 6;
            let end_arr = ((i + 1) * bits - 1) >> 6;
            let start_bit = start_offset & 63;
            let mut s = longs[start_arr] as u64;
            s = (s & !(mask << start_bit)) | ((v as u64 & mask) << start_bit);
            longs[start_arr] = s as i64;
            if start_arr != end_arr {
                let end_offset = 64 - start_bit;
                let j1 = bits - end_offset;
                let mut e = longs[end_arr] as u64;
                e = ((e >> j1) << j1) | ((v as u64 & mask) >> end_offset);
                longs[end_arr] = e as i64;
            }
        }
        longs
    }

    #[test]
    fn unpack_matches_litematica_continuous_stream_all_bit_widths() {
        for (bits, palette_len) in [
            (2usize, 4usize),
            (3, 8),
            (4, 16),
            (5, 32),
            (6, 64),
            (7, 128),
            (8, 256),
        ] {
            let volume = 200usize; // spans many longs
            let values: Vec<usize> = (0..volume).map(|i| (i * 7 + 1) % palette_len).collect();
            let packed = litematica_pack(&values, bits);
            let mut region = Region::new("t".to_string(), (0, 0, 0), (volume as i32, 1, 1));
            region.palette = (0..palette_len)
                .map(|i| BlockState::new(format!("minecraft:b{}", i)))
                .collect();
            assert_eq!(
                region.calculate_bits_per_block(),
                bits,
                "bits setup for palette_len={}",
                palette_len
            );
            // Litematica long-count is ceil(volume*bits/64); confirm nucleation reads exactly that.
            assert_eq!(packed.len(), (volume * bits).div_ceil(64));
            let unpacked = region.unpack_block_states(&packed);
            let values: Vec<u32> = values.iter().map(|&v| v as u32).collect();
            assert_eq!(unpacked, values, "unpack mismatch at bits={}", bits);
        }
    }

    /// Flips and rotations update the air count and tight bounds
    /// analytically instead of rescanning; they must agree with a rescan, and
    /// four quarter turns (or two flips) must restore the cells.
    #[test]
    fn transforms_keep_cached_content_consistent() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n) as i32
        };
        let states = [
            BlockState::new("minecraft:stone".to_string()),
            BlockState::new("minecraft:glass".to_string()),
        ];
        for _ in 0..200 {
            let origin = (next(9) - 4, next(9) - 4, next(9) - 4);
            let size = (next(7) + 1, next(7) + 1, next(7) + 1);
            let mut region = Region::new("T".to_string(), origin, size);
            for _ in 0..next(12) {
                let p = (
                    origin.0 + next(size.0 as u64),
                    origin.1 + next(size.1 as u64),
                    origin.2 + next(size.2 as u64),
                );
                region.set_block(p.0, p.1, p.2, &states[next(2) as usize]);
            }
            let before: Vec<u32> = region.dense_blocks().into_owned();
            let check = |r: &Region| {
                let mut fresh = r.clone();
                fresh.rescan_content();
                assert_eq!(r.non_air_count, fresh.non_air_count);
                assert_eq!(r.tight_bounds, fresh.tight_bounds);
            };
            for flip in 0..3 {
                for _ in 0..2 {
                    match flip {
                        0 => region.flip_x(),
                        1 => region.flip_y(),
                        _ => region.flip_z(),
                    }
                    check(&region);
                }
                assert_eq!(region.dense_blocks().into_owned(), before);
            }
            for axis in 0..3 {
                for _ in 0..4 {
                    let at = region.position;
                    match axis {
                        0 => region.rotate_x_90_at(at).unwrap(),
                        1 => region.rotate_y_90_at(at).unwrap(),
                        _ => region.rotate_z_90_at(at).unwrap(),
                    }
                    check(&region);
                }
                assert_eq!(region.dense_blocks().into_owned(), before);
            }
        }
    }

    #[test]
    fn try_unpack_block_states_requires_the_exact_length() {
        // 4 cells at 2 bits each: exactly one long.
        let region = Region::new("t".to_string(), (0, 0, 0), (2, 1, 2));
        assert!(region.try_unpack_block_states(&[0]).is_ok());
        assert!(region.try_unpack_block_states(&[]).is_err());
        assert!(region.try_unpack_block_states(&[0, 0]).is_err());
    }

    #[test]
    fn test_pack_block_states_to_long_array() {
        //array from 1 to 16
        let blocks = (1..=16).collect::<Vec<u32>>();
        let mut palette = vec![BlockState::new("minecraft:air".to_string())];
        for i in 1..=16 {
            palette.push(BlockState::new(format!("minecraft:wool{}", i)));
        }
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (16, 1, 1));
        region.palette = palette;
        region.set_storage((0, 0, 0), (16, 1, 1), blocks.clone());
        let packed_states = region.create_packed_block_states();
        assert_eq!(packed_states.len(), 2);
        assert_eq!(packed_states, vec![-3013672028691362751, 33756]);

        let unpacked_blocks = region.unpack_block_states(&packed_states);
        assert_eq!(unpacked_blocks, blocks);
    }

    #[test]
    fn test_region_creation() {
        let region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        assert_eq!(region.name, "Test");
        assert_eq!(region.position, (0, 0, 0));
        assert_eq!(region.size, (2, 2, 2));
        assert_eq!(region.volume(), 8);
        assert_eq!(region.palette.len(), 1);
        assert_eq!(region.palette[0].name, "minecraft:air");
    }

    #[test]
    fn test_set_and_get_block() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        assert!(region.set_block(0, 0, 0, &stone));
        assert_eq!(region.get_block(0, 0, 0), Some(&stone));
        assert_eq!(
            region.get_block(1, 1, 1),
            Some(&BlockState::new("minecraft:air".to_string()))
        );
        assert_eq!(region.get_block(2, 2, 2), None);
    }

    #[test]
    fn test_expand_to_fit() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(0, 0, 0, &stone);
        let new_size = (3, 3, 3);
        region.expand_to_fit(new_size.0, new_size.1, new_size.2);

        assert_eq!(region.get_block(0, 0, 0), Some(&stone));
        assert_eq!(
            region.get_block(3, 3, 3),
            Some(&BlockState::new("minecraft:air".to_string()))
        );
    }

    #[test]
    fn test_entities() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let entity = Entity::new("minecraft:creeper".to_string(), (0.5, 0.0, 0.5));

        region.add_entity(entity.clone());
        assert_eq!(region.entities.len(), 1);

        let removed = region.remove_entity(0);
        assert_eq!(removed, Some(entity));
        assert_eq!(region.entities.len(), 0);
    }

    #[test]
    fn test_block_entities() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let block_entity = BlockEntity::new("minecraft:chest".to_string(), (0, 0, 0));

        region.add_block_entity(block_entity.clone());
        assert_eq!(region.block_entities.len(), 1);

        let removed = region.remove_block_entity((0, 0, 0));
        assert_eq!(removed, Some(block_entity));
        assert_eq!(region.block_entities.len(), 0);
    }

    #[test]
    fn test_to_and_from_nbt() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());
        region.set_block(0, 0, 0, &stone);

        let nbt = region.to_nbt();
        let deserialized_region = match nbt {
            NbtTag::Compound(compound) => Region::from_nbt(&compound).unwrap(),
            _ => panic!("Expected NbtTag::Compound"),
        };

        assert_eq!(region.name, deserialized_region.name);
        assert_eq!(region.position, deserialized_region.position);
        assert_eq!(region.size, deserialized_region.size);
        assert_eq!(
            region.get_block(0, 0, 0),
            deserialized_region.get_block(0, 0, 0)
        );
    }

    #[test]
    fn test_to_litematic_nbt() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());
        region.set_block(0, 0, 0, &stone);

        let nbt = region.to_litematic_nbt();

        assert!(nbt.contains_key("Position"));
        assert!(nbt.contains_key("Size"));
        assert!(nbt.contains_key("BlockStatePalette"));
        assert!(nbt.contains_key("BlockStates"));
        assert!(nbt.contains_key("Entities"));
        assert!(nbt.contains_key("TileEntities"));
    }

    #[test]
    fn test_count_blocks() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        assert_eq!(region.count_blocks(), 0);

        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 1, 1, &stone);

        assert_eq!(region.count_blocks(), 2);
    }

    #[test]
    fn test_region_merge() {
        let mut region1 = Region::new("Test1".to_string(), (0, 0, 0), (2, 2, 2));
        let mut region2 = Region::new("Test2".to_string(), (2, 2, 2), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());
        region1.set_block(0, 0, 0, &stone);
        region2.set_block(2, 2, 2, &stone);

        region1.merge(&region2);

        assert_eq!(region1.size, (4, 4, 4));
        assert_eq!(region1.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region1.get_block(2, 2, 2), Some(&stone));
    }

    #[test]
    fn test_region_merge_different_palettes() {
        let mut region1 = Region::new("Test1".to_string(), (0, 0, 0), (2, 2, 2));
        let mut region2 = Region::new("Test2".to_string(), (2, 2, 2), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region1.set_block(0, 0, 0, &stone);
        region2.set_block(2, 2, 2, &dirt);

        region1.merge(&region2);

        assert_eq!(region1.size, (4, 4, 4));
        assert_eq!(region1.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region1.get_block(2, 2, 2), Some(&dirt));
    }

    #[test]
    fn test_region_merge_different_overlapping_palettes() {
        let mut region1 = Region::new("Test1".to_string(), (0, 0, 0), (2, 2, 2));
        let mut region2 = Region::new("Test2".to_string(), (1, 1, 1), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region1.set_block(0, 0, 0, &stone);
        region1.set_block(1, 1, 1, &dirt);

        region2.set_block(2, 2, 2, &dirt);

        region1.merge(&region2);

        assert_eq!(region1.size, (3, 3, 3));
        assert_eq!(region1.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region1.get_block(1, 1, 1), Some(&dirt));
        assert_eq!(region1.get_block(2, 2, 2), Some(&dirt));
    }

    #[test]
    fn test_expand_to_fit_single_block() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        // Place a block at the farthest corner to trigger resizing
        region.set_block(3, 3, 3, &stone);

        assert_eq!(region.position, (0, 0, 0));
        assert_eq!(region.get_block(3, 3, 3), Some(&stone));
        assert_eq!(
            region.get_block(0, 0, 0),
            Some(&BlockState::new("minecraft:air".to_string()))
        );
    }

    #[test]
    fn test_expand_to_fit_negative_coordinates() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let dirt = BlockState::new("minecraft:dirt".to_string());

        // Place a block at a negative coordinate to trigger resizing
        region.set_block(-1, -1, -1, &dirt);

        // The bounds grow exactly to the write (storage padding is invisible).
        assert_eq!(region.position, (-1, -1, -1));
        assert_eq!(region.get_block(-1, -1, -1), Some(&dirt));
        assert_eq!(
            region.get_block(0, 0, 0),
            Some(&BlockState::new("minecraft:air".to_string()))
        );
    }

    #[test]
    fn test_expand_to_fit_large_positive_coordinates() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        // Place a block far away to trigger significant resizing
        region.set_block(10, 10, 10, &stone);

        assert_eq!(region.position, (0, 0, 0));
        assert_eq!(region.get_block(10, 10, 10), Some(&stone));
    }

    #[test]
    fn test_expand_to_fit_corner_to_corner() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        // Place a block at one corner
        region.set_block(0, 0, 0, &stone);

        // Place another block far from the first to trigger resizing
        region.set_block(4, 4, 4, &dirt);

        assert_eq!(region.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region.get_block(4, 4, 4), Some(&dirt));
    }

    #[test]
    fn test_expand_to_fit_multiple_expansions() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        // Perform multiple expansions
        region.set_block(3, 3, 3, &stone);
        region.set_block(7, 7, 7, &stone);
        region.set_block(-2, -2, -2, &stone);

        // With hybrid approach, expect aggressive expansion
        // The exact value depends on your expansion logic, but should be around -66
        assert!(region.position.0 <= -2); // Position should shift to at least -2
        assert!(region.position.1 <= -2); // or more negative due to expansion margin
        assert!(region.position.2 <= -2);

        // These should all work regardless of expansion strategy
        assert_eq!(region.get_block(3, 3, 3), Some(&stone));
        assert_eq!(region.get_block(7, 7, 7), Some(&stone));
        assert_eq!(region.get_block(-2, -2, -2), Some(&stone));
    }

    #[test]
    fn test_expand_to_fit_with_existing_blocks() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (3, 3, 3));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        // Place blocks in the initial region
        region.set_block(0, 0, 0, &stone);
        region.set_block(2, 2, 2, &dirt);

        // Trigger expansion
        region.set_block(5, 5, 5, &stone);

        assert_eq!(region.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region.get_block(2, 2, 2), Some(&dirt));
        assert_eq!(region.get_block(5, 5, 5), Some(&stone));
    }

    #[test]
    fn test_incremental_expansion_in_x() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        for x in 0..32 {
            region.set_block(x, 0, 0, &stone);
            assert_eq!(region.get_block(x, 0, 0), Some(&stone));
        }
    }

    #[test]
    fn test_incremental_expansion_in_y() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        for y in 0..32 {
            region.set_block(0, y, 0, &stone);
            assert_eq!(region.get_block(0, y, 0), Some(&stone));
        }
    }

    #[test]
    fn test_incremental_expansion_in_z() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        for z in 0..32 {
            region.set_block(0, 0, z, &stone);
            assert_eq!(region.get_block(0, 0, z), Some(&stone));
        }
    }

    #[test]
    fn test_incremental_expansion_in_x_y_z() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        for i in 0..32 {
            region.set_block(i, i, i, &stone);
            assert_eq!(region.get_block(i, i, i), Some(&stone));
        }
    }

    #[test]
    fn test_checkerboard_expansion() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        for x in 0..32 {
            for y in 0..32 {
                for z in 0..32 {
                    if (x + y + z) % 2 == 0 {
                        region.set_block(x, y, z, &stone);
                    } else {
                        region.set_block(x, y, z, &dirt);
                    }
                }
            }
        }

        for x in 0..32 {
            for y in 0..32 {
                for z in 0..32 {
                    let expected = if (x + y + z) % 2 == 0 { &stone } else { &dirt };
                    assert_eq!(region.get_block(x, y, z), Some(expected));
                }
            }
        }
    }

    #[test]
    fn test_bounding_box() {
        let region = Region::new("Test".to_string(), (1, 0, 1), (-2, 2, -2));
        let bounding_box = region.get_bounding_box();

        assert_eq!(bounding_box.min, (0, 0, 0));
        assert_eq!(bounding_box.max, (1, 1, 1));

        let region = Region::new("Test".to_string(), (1, 0, 1), (-3, 3, -3));
        let bounding_box = region.get_bounding_box();

        assert_eq!(bounding_box.min, (-1, 0, -1));
        assert_eq!(bounding_box.max, (1, 2, 1));
    }

    #[test]
    fn test_bounds_cell() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let region2 = Region::new("Test".to_string(), (0, 0, 0), (-2, -2, -2));
        region.merge(&region2);
        let cells: std::collections::HashSet<_> =
            (0..region.volume()).map(|i| region.bounds_cell(i)).collect();
        assert_eq!(cells.len(), 27);
        assert!(cells.iter().all(|&(x, y, z)| region.is_in_region(x, y, z)));
        assert_eq!(region.bounds_cell(1), (region.position.0 + 1, region.position.1, region.position.2));
    }

    #[test]
    fn test_merge_negative_size() {
        let mut region1 = Region::new("Test1".to_string(), (0, 0, 0), (-2, -2, -2));
        let mut region2 = Region::new("Test2".to_string(), (-2, -2, -2), (-2, -2, -2));
        let stone = BlockState::new("minecraft:stone".to_string());

        region1.set_block(0, 0, 0, &stone);
        region2.set_block(-2, -2, -2, &stone);

        region1.merge(&region2);

        assert_eq!(region1.size, (4, 4, 4));
        assert_eq!(region1.get_bounding_box().min, (-3, -3, -3));
        assert_eq!(region1.get_bounding_box().max, (0, 0, 0));
        assert_eq!(region1.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region1.get_block(-2, -2, -2), Some(&stone));
    }

    #[test]
    fn test_expand_to_fit_preserve_blocks() {
        let mut region = Region::new("Test".to_string(), (1, 0, 1), (-2, 2, -2));
        let stone = BlockState::new("minecraft:stone".to_string());
        let diamond = BlockState::new("minecraft:diamond_block".to_string());

        // Set some initial blocks
        region.set_block(1, 0, 1, &stone);
        region.set_block(0, 1, 0, &stone);

        // Expand the region by setting a block outside the current bounds
        region.set_block(1, 2, 1, &diamond);

        // Check if the original blocks are preserved
        assert_eq!(region.get_block(1, 0, 1), Some(&stone));
        assert_eq!(region.get_block(0, 1, 0), Some(&stone));

        // Check if the new block is set correctly
        assert_eq!(region.get_block(1, 2, 1), Some(&diamond));
    }

    #[test]
    fn test_tight_bounds_empty_region() {
        let region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));

        // Empty region should have no tight bounds
        assert_eq!(region.get_tight_bounds(), None);
        assert_eq!(region.get_tight_dimensions(), (0, 0, 0));
    }

    #[test]
    fn test_tight_bounds_single_block() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(5, 3, 7, &stone);

        let bounds = region.get_tight_bounds().unwrap();
        assert_eq!(bounds.min, (5, 3, 7));
        assert_eq!(bounds.max, (5, 3, 7));
        assert_eq!(region.get_tight_dimensions(), (1, 1, 1));
    }

    #[test]
    fn test_tight_bounds_multiple_blocks() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        // Place blocks at various positions
        region.set_block(2, 1, 3, &stone);
        region.set_block(5, 4, 8, &dirt);
        region.set_block(3, 2, 5, &stone);

        let bounds = region.get_tight_bounds().unwrap();
        assert_eq!(bounds.min, (2, 1, 3));
        assert_eq!(bounds.max, (5, 4, 8));
        assert_eq!(region.get_tight_dimensions(), (4, 4, 6));
    }

    #[test]
    fn test_tight_bounds_ignores_air() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));
        let stone = BlockState::new("minecraft:stone".to_string());
        let air = BlockState::new("minecraft:air".to_string());

        // Place stones
        region.set_block(1, 1, 1, &stone);
        region.set_block(3, 3, 3, &stone);

        // Place air blocks (should not affect tight bounds)
        region.set_block(0, 0, 0, &air);
        region.set_block(5, 5, 5, &air);

        let bounds = region.get_tight_bounds().unwrap();
        assert_eq!(bounds.min, (1, 1, 1));
        assert_eq!(bounds.max, (3, 3, 3));
        assert_eq!(region.get_tight_dimensions(), (3, 3, 3));
    }

    #[test]
    fn test_tight_bounds_shrink_when_blocks_are_cleared() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));
        let stone = BlockState::new("minecraft:stone".to_string());
        let air = BlockState::new("minecraft:air".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(2, 2, 2, &stone);
        assert_eq!(region.get_tight_dimensions(), (3, 3, 3));

        region.set_block(2, 2, 2, &air);
        let bounds = region.get_tight_bounds().unwrap();
        assert_eq!(bounds.min, (0, 0, 0));
        assert_eq!(bounds.max, (0, 0, 0));
        assert_eq!(region.get_tight_dimensions(), (1, 1, 1));

        region.set_block(0, 0, 0, &air);
        assert_eq!(region.count_non_air_blocks(), 0);
        assert_eq!(region.get_tight_bounds(), None);
        assert_eq!(region.get_tight_dimensions(), (0, 0, 0));
    }

    #[test]
    fn test_tight_bounds_shrink_for_unchecked_and_bulk_clears() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (5, 5, 5));
        let stone = BlockState::new("minecraft:stone".to_string());
        let stone_index = region.get_or_insert_palette_by_state(&stone);
        let air_index = region.cached_air_index as usize;

        region.set_block_at_index_unchecked(stone_index, 0, 0, 0);
        region.set_block_at_index_unchecked(stone_index, 2, 2, 2);
        region.set_block_at_index_unchecked(air_index, 2, 2, 2);
        assert_eq!(region.get_tight_dimensions(), (1, 1, 1));

        region.fill_uniform((0, 0, 0), (2, 2, 2), stone_index);
        assert_eq!(region.get_tight_dimensions(), (3, 3, 3));
        region.fill_uniform((2, 0, 0), (2, 2, 2), air_index);
        assert_eq!(region.get_tight_dimensions(), (2, 3, 3));
        region.fill_uniform((0, 0, 0), (1, 2, 2), air_index);
        assert_eq!(region.get_tight_bounds(), None);
        assert_eq!(region.get_tight_dimensions(), (0, 0, 0));
    }

    #[test]
    fn test_fill_uniform_whole_region_replaces_count_and_bounds() {
        let mut region = Region::new("Test".to_string(), (-2, 3, 5), (4, 3, 2));
        let stone = BlockState::new("minecraft:stone".to_string());
        let stone_index = region.get_or_insert_palette_by_state(&stone);
        let air_index = region.cached_air_index as usize;
        let bounds = region.get_bounding_box();

        region.fill_uniform(bounds.min, bounds.max, stone_index);
        assert_eq!(region.count_non_air_blocks(), 24);
        assert_eq!(region.get_tight_bounds(), Some(bounds.clone()));
        assert!(region.dense_blocks().iter().all(|&index| index as usize == stone_index));

        region.fill_uniform(bounds.min, bounds.max, air_index);
        assert_eq!(region.count_non_air_blocks(), 0);
        assert_eq!(region.get_tight_bounds(), None);
        assert!(region.dense_blocks().iter().all(|&index| index as usize == air_index));
    }

    #[test]
    fn test_tight_bounds_with_expansion() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (5, 5, 5));
        let stone = BlockState::new("minecraft:stone".to_string());

        // Place initial block
        region.set_block(2, 2, 2, &stone);

        let bounds1 = region.get_tight_bounds().unwrap();
        assert_eq!(bounds1.min, (2, 2, 2));
        assert_eq!(bounds1.max, (2, 2, 2));

        // Place block that requires region expansion
        region.set_block(10, 10, 10, &stone);

        let bounds2 = region.get_tight_bounds().unwrap();
        assert_eq!(bounds2.min, (2, 2, 2));
        assert_eq!(bounds2.max, (10, 10, 10));
        assert_eq!(region.get_tight_dimensions(), (9, 9, 9));
    }

    #[test]
    fn test_tight_bounds_vs_allocated_bounds() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        // Place a tiny 2x2x1 structure within initial bounds
        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 0, 0, &stone);
        region.set_block(0, 1, 0, &stone);
        region.set_block(1, 1, 0, &stone);

        // Force expansion by placing a block far away
        region.set_block(10, 10, 10, &stone);

        // The bounds grow exactly to the far block; storage padding is not
        // visible in them.
        let allocated_dims = region.get_dimensions();
        assert_eq!(allocated_dims, (11, 11, 11));

        // Tight dimensions should reflect actual structure (min to max of placed blocks)
        let tight_dims = region.get_tight_dimensions();
        assert_eq!(tight_dims, (11, 11, 11)); // From (0,0,0) to (10,10,10) inclusive
    }

    #[test]
    fn chunked_storage_matches_a_reference_model() {
        // Bounds of ~17.6M cells: past the dense limit, so storage is chunked.
        let states: Vec<BlockState> = ["minecraft:air", "minecraft:stone", "minecraft:dirt"]
            .iter()
            .map(|n| BlockState::new(n.to_string()))
            .collect();
        let mut region = Region::new("R".to_string(), (-130, 0, -130), (260, 260, 260));
        assert!(matches!(region.storage, Storage::Chunked(_)));
        let mut model = std::collections::HashMap::new();
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: i32| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((seed >> 33) % n as u64) as i32
        };
        for _ in 0..2000 {
            let p = (next(260) - 130, next(260), next(260) - 130);
            let state = next(3) as usize;
            region.set_block(p.0, p.1, p.2, &states[state]);
            model.insert(p, state);
        }
        let mirror = |v: i32, lo: i32, hi: i32| hi - (v - lo);
        region.flip_x();
        region.flip_y();
        region.flip_z();
        region.translate(5, -3, 2).unwrap();
        let moved: std::collections::HashMap<_, _> = model
            .into_iter()
            .map(|((x, y, z), s)| {
                let p = (mirror(x, -130, 129), mirror(y, 0, 259), mirror(z, -130, 129));
                ((p.0 + 5, p.1 - 3, p.2 + 2), s)
            })
            .collect();
        for (&(x, y, z), &state) in &moved {
            assert_eq!(region.get_block(x, y, z), Some(&states[state]), "at {:?}", (x, y, z));
        }
        let solid: Vec<_> = moved.iter().filter(|(_, &s)| s != 0).map(|(&p, _)| p).collect();
        assert_eq!(region.count_non_air_blocks(), solid.len());
        let mut fresh = region.clone();
        fresh.rescan_content();
        assert_eq!(fresh.get_tight_bounds(), region.get_tight_bounds());
        let compact = region.to_compact();
        for &(x, y, z) in &solid {
            assert_eq!(compact.get_block(x, y, z), region.get_block(x, y, z));
        }
    }

    #[test]
    fn results_do_not_depend_on_storage_padding() {
        let stone = BlockState::new("minecraft:stone".to_string());
        let log = BlockState::new("minecraft:oak_log".to_string());
        // Same blocks, same declared box; `grown` gets padding from growth.
        let mut exact = Region::new("R".to_string(), (0, 0, 0), (5, 3, 4));
        let mut grown = Region::new("R".to_string(), (0, 0, 0), (1, 1, 1));
        for region in [&mut exact, &mut grown] {
            region.set_block(4, 2, 3, &stone);
            region.set_block(0, 0, 0, &stone);
            region.set_block(1, 0, 2, &log);
        }
        assert_ne!(grown.storage_bounds(), grown.get_bounding_box());
        assert_eq!(exact.get_bounding_box(), grown.get_bounding_box());
        assert_eq!(exact.count_block_types(), grown.count_block_types());
        assert_eq!(grown.get_block(5, 0, 0), None);
        exact.flip_x();
        grown.flip_x();
        exact.flip_z();
        grown.flip_z();
        assert_eq!(exact.dense_blocks(), grown.dense_blocks());
        assert_eq!(exact.get_tight_bounds(), grown.get_tight_bounds());
        assert_eq!(grown.get_block(3, 0, 1).map(|b| b.name.as_str()), Some("minecraft:oak_log"));
    }

    #[test]
    fn test_rebuild_tight_bounds() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));
        let stone = BlockState::new("minecraft:stone".to_string());

        // Place some blocks
        region.set_block(1, 1, 1, &stone);
        region.set_block(5, 5, 5, &stone);

        let bounds_before = region.get_tight_bounds().unwrap();
        assert_eq!(bounds_before.min, (1, 1, 1));
        assert_eq!(bounds_before.max, (5, 5, 5));

        // Rebuild tight bounds (simulating deserialization)
        region.rebuild_tight_bounds();

        let bounds_after = region.get_tight_bounds().unwrap();
        assert_eq!(bounds_after.min, (1, 1, 1));
        assert_eq!(bounds_after.max, (5, 5, 5));
        assert_eq!(region.get_tight_dimensions(), (5, 5, 5));
    }

    // ══════════════════════════════════════════════════════════════════
    // Phase 1: non_air_count tracking tests
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn test_non_air_count_basic() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (4, 4, 4));
        assert_eq!(region.count_blocks(), 0);
        assert!(region.is_empty());

        let stone = BlockState::new("minecraft:stone".to_string());
        region.set_block(0, 0, 0, &stone);
        assert_eq!(region.count_blocks(), 1);
        assert!(!region.is_empty());

        region.set_block(1, 1, 1, &stone);
        assert_eq!(region.count_blocks(), 2);
    }

    #[test]
    fn test_non_air_count_overwrite_non_air_with_non_air() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (4, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region.set_block(0, 0, 0, &stone);
        assert_eq!(region.count_blocks(), 1);

        // Overwrite stone with dirt — count should stay 1
        region.set_block(0, 0, 0, &dirt);
        assert_eq!(region.count_blocks(), 1);
        assert_eq!(region.get_block(0, 0, 0), Some(&dirt));
    }

    #[test]
    fn test_non_air_count_overwrite_non_air_with_air() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (4, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());
        let air = BlockState::new("minecraft:air".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 0, 0, &stone);
        assert_eq!(region.count_blocks(), 2);

        // Replace stone with air — count should decrement
        region.set_block(0, 0, 0, &air);
        assert_eq!(region.count_blocks(), 1);
        assert!(!region.is_empty());

        region.set_block(1, 0, 0, &air);
        assert_eq!(region.count_blocks(), 0);
        assert!(region.is_empty());
    }

    #[test]
    fn test_non_air_count_set_air_on_air() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (4, 4, 4));
        let air = BlockState::new("minecraft:air".to_string());

        // Setting air on already-air should not underflow
        region.set_block(0, 0, 0, &air);
        assert_eq!(region.count_blocks(), 0);
        assert!(region.is_empty());
    }

    #[test]
    fn test_non_air_count_survives_expansion() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (2, 2, 2));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 1, 1, &stone);
        assert_eq!(region.count_blocks(), 2);

        // Trigger expansion
        region.set_block(10, 10, 10, &stone);
        assert_eq!(region.count_blocks(), 3);

        // Original blocks should still be there
        assert_eq!(region.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region.get_block(1, 1, 1), Some(&stone));
    }

    #[test]
    fn test_non_air_count_after_merge() {
        let mut r1 = Region::new("R1".to_string(), (0, 0, 0), (4, 4, 4));
        let mut r2 = Region::new("R2".to_string(), (4, 0, 0), (4, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        r1.set_block(0, 0, 0, &stone);
        r1.set_block(1, 0, 0, &stone);
        r2.set_block(4, 0, 0, &dirt);
        r2.set_block(5, 0, 0, &dirt);
        r2.set_block(6, 0, 0, &dirt);

        r1.merge(&r2);
        assert_eq!(r1.count_blocks(), 5);
    }

    #[test]
    fn test_non_air_count_after_flip() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (4, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 1, 1, &stone);
        region.set_block(2, 2, 2, &stone);
        assert_eq!(region.count_blocks(), 3);

        region.flip_x();
        assert_eq!(region.count_blocks(), 3);

        region.flip_y();
        assert_eq!(region.count_blocks(), 3);

        region.flip_z();
        assert_eq!(region.count_blocks(), 3);
    }

    #[test]
    fn test_non_air_count_after_rotate() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (4, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 1, 1, &stone);
        assert_eq!(region.count_blocks(), 2);

        region.rotate_y(90);
        assert_eq!(region.count_blocks(), 2);

        region.rotate_x(90);
        assert_eq!(region.count_blocks(), 2);

        region.rotate_z(90);
        assert_eq!(region.count_blocks(), 2);
    }

    #[test]
    fn test_non_air_count_after_to_compact() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(2, 2, 2, &stone);
        region.set_block(5, 5, 5, &stone);
        region.set_block(3, 3, 3, &stone);

        let compact = region.to_compact();
        assert_eq!(compact.count_blocks(), 3);
        assert!(!compact.is_empty());
    }

    // ══════════════════════════════════════════════════════════════════
    // Phase 2: expand_to_bounding_box row copy correctness
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn test_expand_preserves_all_blocks_3d() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (3, 3, 3));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());
        let glass = BlockState::new("minecraft:glass".to_string());

        // Fill with a unique pattern per position
        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 0, 0, &dirt);
        region.set_block(2, 0, 0, &glass);
        region.set_block(0, 1, 1, &dirt);
        region.set_block(1, 2, 2, &glass);
        region.set_block(2, 2, 0, &stone);

        // Expand in negative direction
        region.set_block(-5, -5, -5, &stone);

        // Verify all original blocks survived the expansion
        assert_eq!(region.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region.get_block(1, 0, 0), Some(&dirt));
        assert_eq!(region.get_block(2, 0, 0), Some(&glass));
        assert_eq!(region.get_block(0, 1, 1), Some(&dirt));
        assert_eq!(region.get_block(1, 2, 2), Some(&glass));
        assert_eq!(region.get_block(2, 2, 0), Some(&stone));
        assert_eq!(region.get_block(-5, -5, -5), Some(&stone));
    }

    #[test]
    fn test_expand_with_negative_origin() {
        let mut region = Region::new("Test".to_string(), (-2, -2, -2), (4, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(-2, -2, -2, &stone);
        region.set_block(1, 1, 1, &stone);

        // Expand further negative
        region.set_block(-10, -10, -10, &stone);

        assert_eq!(region.get_block(-2, -2, -2), Some(&stone));
        assert_eq!(region.get_block(1, 1, 1), Some(&stone));
        assert_eq!(region.get_block(-10, -10, -10), Some(&stone));
    }

    // ══════════════════════════════════════════════════════════════════
    // Phase 3: Flip correctness — double flip must restore original
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn test_flip_x_double_restores_original() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (5, 3, 4));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(4, 2, 3, &dirt);
        region.set_block(2, 1, 2, &stone);

        let original_blocks = region.dense_blocks().into_owned();

        region.flip_x();
        region.flip_x();

        assert_eq!(region.dense_blocks().into_owned(), original_blocks);
    }

    #[test]
    fn test_flip_y_double_restores_original() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (5, 3, 4));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(4, 2, 3, &dirt);
        region.set_block(2, 1, 2, &stone);

        let original_blocks = region.dense_blocks().into_owned();

        region.flip_y();
        region.flip_y();

        assert_eq!(region.dense_blocks().into_owned(), original_blocks);
    }

    #[test]
    fn test_flip_z_double_restores_original() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (5, 3, 4));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(4, 2, 3, &dirt);
        region.set_block(2, 1, 2, &stone);

        let original_blocks = region.dense_blocks().into_owned();

        region.flip_z();
        region.flip_z();

        assert_eq!(region.dense_blocks().into_owned(), original_blocks);
    }

    #[test]
    fn test_flip_x_odd_width() {
        // Odd width: middle column should stay in place
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (3, 1, 1));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());
        let glass = BlockState::new("minecraft:glass".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 0, 0, &dirt);
        region.set_block(2, 0, 0, &glass);

        region.flip_x();

        // After flip_x: block at x=0 should now be at x=2 and vice versa
        // But palette is also transformed, so check via get_block
        // The block content at position 0 should now be what was at position 2
        let b0 = region.get_block(0, 0, 0).unwrap();
        let b2 = region.get_block(2, 0, 0).unwrap();
        // glass was at x=2, should now be at x=0
        assert!(b0.name.contains("glass"));
        // stone was at x=0, should now be at x=2
        assert!(b2.name.contains("stone"));
    }

    #[test]
    fn test_flip_y_odd_height() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (1, 3, 1));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(0, 2, 0, &dirt);

        region.flip_y();

        let b0 = region.get_block(0, 0, 0).unwrap();
        let b2 = region.get_block(0, 2, 0).unwrap();
        assert!(b0.name.contains("dirt"));
        assert!(b2.name.contains("stone"));
    }

    #[test]
    fn test_flip_z_odd_length() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (1, 1, 3));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(0, 0, 2, &dirt);

        region.flip_z();

        let b0 = region.get_block(0, 0, 0).unwrap();
        let b2 = region.get_block(0, 0, 2).unwrap();
        assert!(b0.name.contains("dirt"));
        assert!(b2.name.contains("stone"));
    }

    #[test]
    fn test_flip_dimension_1() {
        // Flipping along an axis where that dimension is 1 should be a no-op for blocks
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (1, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(0, 3, 3, &stone);

        let original_blocks = region.dense_blocks().into_owned();
        region.flip_x();
        assert_eq!(region.dense_blocks().into_owned(), original_blocks);
    }

    // ══════════════════════════════════════════════════════════════════
    // Phase 4: to_compact row copy correctness
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn test_to_compact_preserves_all_blocks() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (20, 20, 20));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());
        let glass = BlockState::new("minecraft:glass".to_string());

        // Place blocks at various positions
        region.set_block(5, 5, 5, &stone);
        region.set_block(10, 10, 10, &dirt);
        region.set_block(7, 8, 9, &glass);
        region.set_block(5, 10, 5, &stone);
        region.set_block(10, 5, 10, &dirt);

        let compact = region.to_compact();

        // All blocks should be retrievable at the same world coordinates
        assert_eq!(compact.get_block(5, 5, 5), Some(&stone));
        assert_eq!(compact.get_block(10, 10, 10), Some(&dirt));
        assert_eq!(compact.get_block(7, 8, 9), Some(&glass));
        assert_eq!(compact.get_block(5, 10, 5), Some(&stone));
        assert_eq!(compact.get_block(10, 5, 10), Some(&dirt));
        assert_eq!(compact.count_blocks(), 5);
    }

    #[test]
    fn test_to_compact_single_block() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (100, 100, 100));
        let stone = BlockState::new("minecraft:stone".to_string());

        region.set_block(50, 50, 50, &stone);

        let compact = region.to_compact();
        assert_eq!(compact.size, (1, 1, 1));
        assert_eq!(compact.get_block(50, 50, 50), Some(&stone));
        assert_eq!(compact.count_blocks(), 1);
    }

    #[test]
    fn test_to_compact_empty_region() {
        let region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));

        let compact = region.to_compact();
        assert_eq!(compact.count_blocks(), 0);
        assert!(compact.is_empty());
    }

    #[test]
    fn test_to_compact_air_not_counted() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (10, 10, 10));
        let stone = BlockState::new("minecraft:stone".to_string());

        // Place blocks in a line
        for x in 3..7 {
            region.set_block(x, 5, 5, &stone);
        }

        let compact = region.to_compact();
        assert_eq!(compact.count_blocks(), 4);

        // Air blocks between stone and edges should exist in compact but not be counted
        let air_pos = compact.get_block(3, 5, 5);
        assert_eq!(air_pos, Some(&stone));
    }

    // ══════════════════════════════════════════════════════════════════
    // Phase 5: Merge palette remap correctness
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn test_merge_palette_remap_correctness() {
        let mut r1 = Region::new("R1".to_string(), (0, 0, 0), (4, 4, 4));
        let mut r2 = Region::new("R2".to_string(), (4, 0, 0), (4, 4, 4));

        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());
        let glass = BlockState::new("minecraft:glass".to_string());
        let oak = BlockState::new("minecraft:oak_planks".to_string());

        // r1 has stone, dirt
        r1.set_block(0, 0, 0, &stone);
        r1.set_block(1, 0, 0, &dirt);

        // r2 has glass, oak (different palette)
        r2.set_block(4, 0, 0, &glass);
        r2.set_block(5, 0, 0, &oak);

        r1.merge(&r2);

        // All blocks should be correct after palette remapping
        assert_eq!(r1.get_block(0, 0, 0), Some(&stone));
        assert_eq!(r1.get_block(1, 0, 0), Some(&dirt));
        assert_eq!(r1.get_block(4, 0, 0), Some(&glass));
        assert_eq!(r1.get_block(5, 0, 0), Some(&oak));
    }

    #[test]
    fn test_merge_air_from_other_does_not_overwrite() {
        let mut r1 = Region::new("R1".to_string(), (0, 0, 0), (4, 4, 4));
        let r2 = Region::new("R2".to_string(), (0, 0, 0), (4, 4, 4));

        let stone = BlockState::new("minecraft:stone".to_string());

        // r1 has a stone block; r2 has air at the same position
        r1.set_block(0, 0, 0, &stone);

        r1.merge(&r2);

        // Air from r2 should NOT overwrite stone from r1
        assert_eq!(r1.get_block(0, 0, 0), Some(&stone));
    }

    #[test]
    fn test_merge_overlapping_non_air_overwrites() {
        let mut r1 = Region::new("R1".to_string(), (0, 0, 0), (4, 4, 4));
        let mut r2 = Region::new("R2".to_string(), (0, 0, 0), (4, 4, 4));

        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        r1.set_block(0, 0, 0, &stone);
        r2.set_block(0, 0, 0, &dirt);

        r1.merge(&r2);

        // Dirt from r2 should overwrite stone from r1
        assert_eq!(r1.get_block(0, 0, 0), Some(&dirt));
    }

    // ══════════════════════════════════════════════════════════════════
    // Cross-phase: cached fields consistency after complex operations
    // ══════════════════════════════════════════════════════════════════

    #[test]
    fn test_cached_dims_after_rotation() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (3, 5, 7));
        let stone = BlockState::new("minecraft:stone".to_string());
        region.set_block(0, 0, 0, &stone);

        // After rotate_y(90): (3,5,7) -> (7,5,3)
        region.rotate_y(90);
        let dims = region.get_dimensions();
        assert_eq!(dims, (7, 5, 3));

        assert_eq!(region.get_block(6, 0, 0), Some(&stone));
    }

    #[test]
    fn test_blocks_survive_expand() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (3, 3, 3));
        let stone = BlockState::new("minecraft:stone".to_string());
        region.set_block(0, 0, 0, &stone);

        // Trigger expansion
        region.set_block(20, 20, 20, &stone);

        assert_eq!(region.get_block(0, 0, 0), Some(&stone));
        assert_eq!(region.get_block(20, 20, 20), Some(&stone));
    }

    #[test]
    fn test_nbt_roundtrip_preserves_count() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (4, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());
        let dirt = BlockState::new("minecraft:dirt".to_string());

        region.set_block(0, 0, 0, &stone);
        region.set_block(1, 1, 1, &dirt);
        region.set_block(2, 2, 2, &stone);

        let nbt = region.to_nbt();
        let deserialized = match nbt {
            NbtTag::Compound(compound) => Region::from_nbt(&compound).unwrap(),
            _ => panic!("Expected NbtTag::Compound"),
        };

        assert_eq!(deserialized.count_blocks(), 3);
        assert!(!deserialized.is_empty());
        assert_eq!(deserialized.get_block(0, 0, 0), Some(&stone));
        assert_eq!(deserialized.get_block(1, 1, 1), Some(&dirt));
        assert_eq!(deserialized.get_block(2, 2, 2), Some(&stone));
    }

    #[test]
    fn test_full_solid_fill_then_clear() {
        let mut region = Region::new("Test".to_string(), (0, 0, 0), (4, 4, 4));
        let stone = BlockState::new("minecraft:stone".to_string());
        let air = BlockState::new("minecraft:air".to_string());

        // Fill entirely with stone
        for y in 0..4 {
            for z in 0..4 {
                for x in 0..4 {
                    region.set_block(x, y, z, &stone);
                }
            }
        }
        assert_eq!(region.count_blocks(), 64);

        // Clear every block back to air
        for y in 0..4 {
            for z in 0..4 {
                for x in 0..4 {
                    region.set_block(x, y, z, &air);
                }
            }
        }
        assert_eq!(region.count_blocks(), 0);
        assert!(region.is_empty());
    }
}
