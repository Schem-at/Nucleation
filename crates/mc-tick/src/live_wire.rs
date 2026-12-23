//! Local instruction selection for vanilla dust. A word stores a mask of
//! dust offsets and a mask of faces that need real-time non-dust queries.
//! No signal level, scheduled event, entity, or comparator output is cached.
use crate::state::StateId;
use crate::vanilla::{INFO_CONDUCTOR, INFO_POWERED, INFO_SIGNAL_SOURCE, INFO_WIRE, SHIFT_LEVEL};
use std::sync::Arc;

const MAX_CELLS: usize = 8 * 1024 * 1024;
const READY: u32 = 1 << 31;
const WIRE_MASK: u32 = (1 << 12) - 1;
const SOURCE: u8 = 4;

/// Statistics for this world's current cache allocation. Counts start over
/// on resize, rules replacement, clone, or disabling plans.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LiveWireStats {
    /// Whether this world permits planned reads on eligible dust.
    pub enabled: bool,
    /// Bytes occupied by the voxel table alone.
    pub table_bytes: usize,
    /// Number of plans built, including rebuilds.
    pub builds: u64,
    /// Cached plans evicted because of nearby topology edits.
    pub invalidations: u64,
}

#[derive(Default)]
pub(crate) struct Plans {
    disabled: bool,
    table: Option<Box<Table>>,
}

// Checkpoints keep configuration, never derived offsets. Cache state and
// acceleration policy have no effect on semantic equality.
impl Clone for Plans {
    fn clone(&self) -> Self {
        Self {
            disabled: self.disabled,
            table: None,
        }
    }
}
impl PartialEq for Plans {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Plans {}

struct Table {
    builds: u64,
    invalidations: u64,
    info: Arc<[u32]>,
    class: Vec<u8>,
    words: Vec<u32>,
    dust: [isize; 12],
    faces: [isize; 6],
    affected: Vec<isize>,
}
impl Table {
    fn new(len: usize, row: isize, layer: isize, info: &Arc<[u32]>) -> Box<Self> {
        let faces = [-layer, layer, -row, row, -1, 1];
        let dust = std::array::from_fn(|i| faces[2 + i % 4] + [0, layer, -layer][i / 4]);
        // Two steps suffice for strong power through a conductor, dust
        // stairs and the cover above the receiver. Include the receiver.
        let mut affected = vec![0];
        for d in faces {
            affected.push(d);
            for e in faces {
                affected.push(d + e)
            }
        }
        affected.sort_unstable();
        affected.dedup();
        let class = info
            .iter()
            .map(|bits| {
                let mut c = (bits & (INFO_WIRE | INFO_CONDUCTOR)) as u8;
                if bits & INFO_POWERED != 0
                    || (bits & INFO_WIRE == 0 && bits & INFO_SIGNAL_SOURCE != 0)
                {
                    c |= SOURCE
                }
                c
            })
            .collect();
        Box::new(Self {
            builds: 0,
            invalidations: 0,
            info: info.clone(),
            class,
            words: vec![0; len],
            dust,
            faces,
            affected,
        })
    }
    #[inline]
    fn kind(&self, state: StateId) -> u8 {
        self.class.get(state.raw() as usize).copied().unwrap_or(0)
    }
    #[cold]
    fn invalidate(&mut self, index: usize) {
        // Only interior cells have plans. At a border a stride crossing a
        // row may evict an extra plan, but can never miss a dependency.
        for &offset in &self.affected {
            if let Some(word) = self.words.get_mut(index.wrapping_add_signed(offset)) {
                if *word != 0 {
                    self.invalidations += 1;
                    *word = 0;
                }
            }
        }
    }
    fn compile(&self, states: &[StateId], base: usize) -> u32 {
        let at = |d| self.kind(states[base.wrapping_add_signed(d)]);
        let mut word = READY;
        let covered = at(self.faces[1]) & INFO_CONDUCTOR as u8 != 0;
        for (i, &d) in self.faces.iter().enumerate() {
            let side = at(d);
            let solid = side & INFO_CONDUCTOR as u8 != 0;
            if side & SOURCE != 0 || (solid && self.faces.iter().any(|e| at(d + e) & SOURCE != 0)) {
                word |= 1 << (12 + i);
            }
            if i < 2 {
                continue;
            }
            if side & INFO_WIRE as u8 != 0 {
                word |= 1 << (i - 2)
            }
            if !solid || !covered {
                let j = i - 2 + if solid { 4 } else { 8 };
                if at(self.dust[j]) & INFO_WIRE as u8 != 0 {
                    word |= 1 << j
                }
            }
        }
        word
    }
}
impl Plans {
    pub(crate) fn stats(&self) -> LiveWireStats {
        let mut stats = LiveWireStats {
            enabled: !self.disabled,
            ..Default::default()
        };
        if let Some(t) = &self.table {
            stats.table_bytes = std::mem::size_of_val(t.words.as_slice());
            stats.builds = t.builds;
            stats.invalidations = t.invalidations;
        }
        stats
    }
    pub(crate) fn clear(&mut self) {
        self.table = None;
    }
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.disabled = !enabled;
        if !enabled {
            self.clear()
        }
    }
    #[inline]
    pub(crate) fn changed(&mut self, index: usize, old: StateId, new: StateId) {
        if let Some(cache) = self.table.as_mut() {
            if cache.kind(old) != cache.kind(new) {
                cache.invalidate(index)
            }
        }
    }
    #[inline(always)]
    pub(crate) fn is_active(&self, vol: usize) -> bool {
        !self.disabled && vol <= MAX_CELLS
    }

    #[inline]
    pub(crate) fn query(
        &mut self,
        states: &[StateId],
        base: usize,
        row: isize,
        layer: isize,
        info: &Arc<[u32]>,
    ) -> Option<(u8, u8)> {
        if self.disabled || states.len() > MAX_CELLS || info.is_empty() {
            return None;
        }
        if self
            .table
            .as_ref()
            .is_none_or(|t| !Arc::ptr_eq(&t.info, info))
        {
            self.table = Some(Table::new(states.len(), row, layer, info));
        }
        let t = self.table.as_mut()?;
        let mut word = t.words[base];
        if word == 0 {
            word = t.compile(states, base);
            t.builds += 1;
            t.words[base] = word;
        }
        let mut mask = word & WIRE_MASK;
        let mut best = 0u8;
        while mask != 0 {
            let offset = t.dust[mask.trailing_zeros() as usize];
            let id = states[base.wrapping_add_signed(offset)];
            // Wire membership is part of the invalidation signature, and
            // only in-table states can have the wire bit set.
            best = best.max(((info[id.raw() as usize] >> SHIFT_LEVEL) & 15) as u8);
            mask &= mask - 1;
        }
        Some((best.saturating_sub(1), (word >> 12) as u8))
    }
}
