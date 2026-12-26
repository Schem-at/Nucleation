//! Palette-indexed traversal shared by the whole-schematic analyses (diff,
//! fingerprint, autostack): resolve each distinct block state once, then walk
//! cells as small integers instead of hashing or cloning a [`BlockState`] per
//! cell.

use super::UniversalSchematic;
use crate::region::Region;
use crate::BlockState;
use rustc_hash::FxHashMap;

/// The distinct block states of every region, and how to walk the cells that
/// use them.
pub(crate) struct StateCells<'a> {
    /// Distinct states in first-seen palette order (default region first, then
    /// named regions by name). May include states no cell uses.
    pub states: Vec<&'a BlockState>,
    /// Each region with its palette index -> `states` index table.
    regions: Vec<(&'a Region, Vec<u32>)>,
}

impl UniversalSchematic {
    pub(crate) fn state_cells(&self) -> StateCells<'_> {
        let mut states = Vec::new();
        let mut ids: FxHashMap<&BlockState, u32> = FxHashMap::default();
        let regions = std::iter::once(&self.default_region)
            .chain(Self::sorted_named_regions(self))
            .map(|region| {
                let remap = region
                    .palette
                    .iter()
                    .map(|state| {
                        *ids.entry(state).or_insert_with(|| {
                            states.push(state);
                            (states.len() - 1) as u32
                        })
                    })
                    .collect();
                (region, remap)
            })
            .collect();
        StateCells { states, regions }
    }
}

impl StateCells<'_> {
    /// Whether more than one region holds content, so that two visited cells
    /// may share a position.
    pub fn may_overlap(&self) -> bool {
        self.regions.iter().filter(|(r, _)| !r.is_empty()).count() > 1
    }

    /// Visit `(position, states index)` for every cell inside each region's
    /// content bounds, in [`UniversalSchematic::iter_blocks`] order (air
    /// inside the bounds included).
    pub fn for_each(&self, mut visit: impl FnMut((i32, i32, i32), u32)) {
        for (region, remap) in &self.regions {
            let Some(b) = region.get_tight_bounds() else {
                continue;
            };
            for y in b.min.1..=b.max.1 {
                for z in b.min.2..=b.max.2 {
                    for (x0, cells) in region.storage().row(y, z, b.min.0, b.max.0) {
                        for (x, &index) in (x0..).zip(cells.iter()) {
                            visit((x, y, z), remap[index as usize]);
                        }
                    }
                }
            }
        }
    }
}

/// Position -> cell number, for cells numbered `0..n` with distinct positions.
/// A flat array over the bounding box unless the cells are too scattered for
/// one, where it falls back to a hash map.
pub(crate) enum PositionIndex {
    Dense {
        min: (i32, i32, i32),
        dims: [u32; 3],
        /// Cell number, or [`EMPTY`].
        cells: Vec<u32>,
    },
    Sparse(FxHashMap<(i32, i32, i32), u32>),
}

const EMPTY: u32 = u32::MAX;

impl PositionIndex {
    pub fn new(positions: &[(i32, i32, i32)]) -> Self {
        let Some((min, max)) = bounds(positions) else {
            return Self::Sparse(FxHashMap::default());
        };
        let extent = |lo: i32, hi: i32| (hi as i64 - lo as i64 + 1) as u64;
        let dims = [extent(min.0, max.0), extent(min.1, max.1), extent(min.2, max.2)];
        let volume = dims
            .iter()
            .try_fold(1u64, |v, &d| v.checked_mul(d))
            .unwrap_or(u64::MAX);
        // A hash map entry costs ~18 bytes per cell at typical load: a box up
        // to 16 cells per occupied one is comparable, and far faster.
        if volume > (positions.len() as u64 * 16).max(1 << 16) {
            let mut map =
                FxHashMap::with_capacity_and_hasher(positions.len(), Default::default());
            map.extend(positions.iter().copied().zip(0u32..));
            return Self::Sparse(map);
        }
        let dims = dims.map(|d| d as u32);
        let mut index = Self::Dense {
            min,
            dims,
            cells: vec![EMPTY; volume as usize],
        };
        for (n, &p) in (0u32..).zip(positions) {
            let slot = index.slot(p);
            if let (Self::Dense { cells, .. }, Some(slot)) = (&mut index, slot) {
                cells[slot] = n;
            }
        }
        index
    }

    #[inline]
    fn slot(&self, p: (i32, i32, i32)) -> Option<usize> {
        let Self::Dense { min, dims, .. } = self else {
            return None;
        };
        // Below-minimum coordinates wrap to huge values and fail the bound.
        let x = p.0.wrapping_sub(min.0) as u32;
        let y = p.1.wrapping_sub(min.1) as u32;
        let z = p.2.wrapping_sub(min.2) as u32;
        (x < dims[0] && y < dims[1] && z < dims[2]).then(|| {
            x as usize + dims[0] as usize * (z as usize + dims[2] as usize * y as usize)
        })
    }

    #[inline]
    pub fn get(&self, p: (i32, i32, i32)) -> Option<u32> {
        match self {
            Self::Dense { cells, .. } => {
                let n = cells[self.slot(p)?];
                (n != EMPTY).then_some(n)
            }
            Self::Sparse(map) => map.get(&p).copied(),
        }
    }
}

/// Componentwise min and max corner, `None` when empty.
pub(crate) fn bounds(
    positions: &[(i32, i32, i32)],
) -> Option<((i32, i32, i32), (i32, i32, i32))> {
    let (&first, rest) = positions.split_first()?;
    Some(rest.iter().fold((first, first), |(lo, hi), p| {
        (
            (lo.0.min(p.0), lo.1.min(p.1), lo.2.min(p.2)),
            (hi.0.max(p.0), hi.1.max(p.1), hi.2.max(p.2)),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_index_dense_and_sparse_agree() {
        let near: Vec<_> = (0..50).map(|i| (i % 5 - 2, i / 25, i % 25 / 5)).collect();
        let far = vec![(i32::MIN, 0, i32::MAX), (0, 0, 0), (i32::MAX, 7, i32::MIN)];
        assert!(matches!(PositionIndex::new(&near), PositionIndex::Dense { .. }));
        assert!(matches!(PositionIndex::new(&far), PositionIndex::Sparse(_)));
        for cells in [near, far] {
            let index = PositionIndex::new(&cells);
            for (n, &p) in cells.iter().enumerate() {
                assert_eq!(index.get(p), Some(n as u32));
            }
            assert_eq!(index.get((-3, 0, 0)), None);
            assert_eq!(index.get((i32::MAX, i32::MAX, i32::MAX)), None);
        }
        assert_eq!(PositionIndex::new(&[]).get((0, 0, 0)), None);
    }

    #[test]
    fn state_cells_matches_iter_blocks_across_regions() {
        let mut s = UniversalSchematic::new("t".into());
        s.set_block_str(0, 0, 0, "minecraft:stone");
        s.set_block_str(3, 2, 1, "minecraft:dirt");
        for (name, x) in [("b", 10), ("a", -4)] {
            s.set_block_in_region_str(name, x, 1, 1, "minecraft:dirt");
            s.set_block_in_region_str(name, x + 2, 1, 1, "minecraft:glass");
        }
        let resolved = s.state_cells();
        let mut walked = Vec::new();
        resolved.for_each(|p, id| walked.push((p, resolved.states[id as usize].clone())));
        let expected: Vec<_> = s
            .iter_blocks()
            .map(|(p, b)| ((p.x, p.y, p.z), b.clone()))
            .collect();
        assert_eq!(walked, expected);
        assert!(resolved.may_overlap());
    }
}
