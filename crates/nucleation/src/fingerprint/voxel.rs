//! Dense occupancy grid from a tokenized build (shared by the footprint and the
//! phase-2 diff aligner). Normalized to the build's min corner.

use crate::fingerprint::canonical::merge_bounds;
use crate::fingerprint::FingerprintSpec;
use crate::universal_schematic::UniversalSchematic;

pub struct Grid {
    pub dims: [usize; 3], // x, y, z
    pub data: Vec<f32>,   // row-major, x-fastest; 1.0 = occupied
}

pub fn occupancy_grid(schem: &UniversalSchematic, spec: &FingerprintSpec) -> Grid {
    let cells = schem.state_cells();
    let usage = cells.usage();
    let occupied: Vec<bool> = cells
        .states
        .iter()
        .zip(&usage)
        .map(|(state, usage)| usage.is_some() && spec.blocks.tokenize(state).is_some())
        .collect();
    let Some((mn, mx)) = merge_bounds(&usage, |state| occupied[state]) else {
        return Grid {
            dims: [0, 0, 0],
            data: vec![],
        };
    };
    let dims = [
        (mx.0 - mn.0 + 1) as usize,
        (mx.1 - mn.1 + 1) as usize,
        (mx.2 - mn.2 + 1) as usize,
    ];
    let mut data = vec![0.0f32; dims[0] * dims[1] * dims[2]];
    cells.for_each(|(x, y, z), state| {
        if occupied[state as usize] {
            let (i, j, k) = (
                (x - mn.0) as usize,
                (y - mn.1) as usize,
                (z - mn.2) as usize,
            );
            data[i + dims[0] * (j + dims[1] * k)] = 1.0;
        }
    });
    Grid { dims, data }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::testgen::filled_box;
    use crate::fingerprint::FingerprintSpec;

    #[test]
    fn voxelizes_occupancy() {
        let s = filled_box((5, 5, 5), (6, 5, 5), "minecraft:stone"); // 2 cells
        let grid = occupancy_grid(&s, &FingerprintSpec::structural());
        assert_eq!(grid.dims, [2, 1, 1]);
        assert_eq!(grid.data.iter().filter(|&&v| v != 0.0).count(), 2);
    }
}
