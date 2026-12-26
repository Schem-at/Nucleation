//! Cluster change cells into connected regions (face-connectivity).

use rustc_hash::FxHashMap;

use crate::diff::{Diff, IVec3};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegionKind {
    Added,
    Removed,
    Changed,
    Swapped,
    Mixed,
}

#[derive(Clone, Debug)]
pub struct Region {
    pub min: IVec3,
    pub max: IVec3,
    pub kind: RegionKind,
    pub count: u32,
}

/// Connected groups of changed cells, ordered by their first cell (x, then y,
/// then z).
pub fn regions(diff: &Diff) -> Vec<Region> {
    let mut kind_of: FxHashMap<IVec3, RegionKind> = FxHashMap::default();
    for (p, _) in &diff.added {
        kind_of.insert(*p, RegionKind::Added);
    }
    for (p, _) in &diff.removed {
        kind_of.insert(*p, RegionKind::Removed);
    }
    for (p, _, _) in &diff.changed {
        kind_of.insert(*p, RegionKind::Changed);
    }
    for (p, _, _) in &diff.swapped {
        kind_of.insert(*p, RegionKind::Swapped);
    }

    let mut starts: Vec<IVec3> = kind_of.keys().copied().collect();
    starts.sort_unstable();
    let mut out = Vec::new();
    let neighbours = |(x, y, z): IVec3| {
        [
            (x + 1, y, z),
            (x - 1, y, z),
            (x, y + 1, z),
            (x, y - 1, z),
            (x, y, z + 1),
            (x, y, z - 1),
        ]
    };
    let mut pending = Vec::new();
    for start in starts {
        // Cells leave the map as a region claims them.
        let Some(mut kind) = kind_of.remove(&start) else {
            continue;
        };
        pending.push(start);
        let (mut mn, mut mx) = (start, start);
        let mut count = 0u32;
        while let Some(p) = pending.pop() {
            count += 1;
            mn = (mn.0.min(p.0), mn.1.min(p.1), mn.2.min(p.2));
            mx = (mx.0.max(p.0), mx.1.max(p.1), mx.2.max(p.2));
            for n in neighbours(p) {
                if let Some(other) = kind_of.remove(&n) {
                    if other != kind {
                        kind = RegionKind::Mixed;
                    }
                    pending.push(n);
                }
            }
        }
        out.push(Region {
            min: mn,
            max: mx,
            kind,
            count,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_state::BlockState;
    use crate::diff::{diff, DiffSpec};
    use crate::fingerprint::testgen::filled_box;
    use crate::fingerprint::FingerprintSpec;

    #[test]
    fn regions_come_in_position_order() {
        let mut a = crate::UniversalSchematic::new("a".into());
        a.set_block(0, 0, 0, &BlockState::new("minecraft:stone"));
        let mut b = a.clone();
        for x in 1..20 {
            b.set_block(x * 3, 0, 0, &BlockState::new("minecraft:stone"));
        }
        let mut spec = DiffSpec::from_preset(FingerprintSpec::exact());
        spec.fingerprint.symmetry = crate::fingerprint::symmetry::Symmetry::None;
        let regs = regions(&crate::diff::diff_identity(&a, &b, &spec));
        assert_eq!(regs.len(), 19);
        assert!(regs.windows(2).all(|w| w[0].min < w[1].min));
    }

    #[test]
    fn swapped_cells_form_a_swapped_region() {
        use crate::fingerprint::testgen::repalette;
        let a = filled_box((0, 0, 0), (2, 0, 0), "minecraft:stone");
        let b = repalette(&a, "minecraft:stone", "minecraft:cobblestone");
        let spec = DiffSpec::from_preset(FingerprintSpec::exact());
        let d = diff(&a, &b, &spec);
        assert!(
            !d.swapped.is_empty(),
            "pure re-palette yields swapped cells"
        );
        let regs = regions(&d);
        let covered: usize = regs.iter().map(|r| r.count as usize).sum();
        assert_eq!(covered, d.swapped.len(), "every swapped cell is clustered");
        assert!(
            regs.iter().any(|r| r.kind == RegionKind::Swapped),
            "a region reports kind Swapped"
        );
    }

    #[test]
    fn swapped_adjacent_to_added_is_mixed() {
        let a = filled_box((0, 0, 0), (0, 0, 0), "minecraft:stone");
        let mut b = filled_box((0, 0, 0), (0, 0, 0), "minecraft:cobblestone"); // swap at origin
        b.set_block(1, 0, 0, &BlockState::new("minecraft:glass")); // added, face-adjacent
        let spec = DiffSpec::from_preset(FingerprintSpec::exact());
        let d = diff(&a, &b, &spec);
        assert_eq!(d.swapped.len(), 1);
        assert_eq!(d.added.len(), 1);
        let regs = regions(&d);
        assert_eq!(regs.len(), 1, "adjacent swapped+added → one cluster");
        assert_eq!(regs[0].kind, RegionKind::Mixed);
    }

    #[test]
    fn two_separate_added_blobs_make_two_regions() {
        let a = filled_box((0, 0, 0), (0, 0, 0), "minecraft:stone");
        let mut b = filled_box((0, 0, 0), (0, 0, 0), "minecraft:stone");
        b.set_block(10, 0, 0, &BlockState::new("minecraft:stone"));
        b.set_block(20, 0, 0, &BlockState::new("minecraft:stone"));
        let spec = DiffSpec::from_preset(FingerprintSpec::structural());
        let d = diff(&a, &b, &spec);
        let regs = regions(&d);
        assert_eq!(regs.len(), 2, "two separated added cells → two regions");
        assert!(regs.iter().all(|r| matches!(r.kind, RegionKind::Added)));
    }
}
