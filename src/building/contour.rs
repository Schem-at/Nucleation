//! Sub-voxel fitting for block-centred implicit surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    Empty,
    Cube,
    Slab(&'static str),
    Stair {
        half: &'static str,
        facing: &'static str,
        shape: &'static str,
    },
}

/// Minimize symmetric difference between the solid and each permitted
/// Minecraft shape. Each octant contributes 8 evenly spaced samples. Bits in
/// the candidate masks run east, south, up, in increasing significance.
pub fn fit(inside: impl Fn([f64; 3]) -> bool, slabs: bool, stairs: bool) -> Fit {
    let mut cost = [8i32; 8];
    for x in 0..4 {
        for z in 0..4 {
            for y in 0..4 {
                if inside([x, y, z].map(|v| (v as f64 - 1.5) * 0.25)) {
                    cost[(x / 2) + 2 * (z / 2) + 4 * (y / 2)] -= 2;
                }
            }
        }
    }
    let mut best = (0, Fit::Empty);
    let mut consider = |mask: u8, fit: Fit| {
        let score = cost
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, n)| *n)
            .sum();
        if score < best.0 {
            best = (score, fit)
        }
    };
    consider(255, Fit::Cube);
    for (half, base, shift) in [("bottom", 15, 4), ("top", 240, 0)] {
        if slabs {
            consider(base, Fit::Slab(half));
        }
        if stairs {
            let directions = [("north", 3), ("east", 10), ("south", 12), ("west", 5)];
            for (i, (facing, side)) in directions.into_iter().enumerate() {
                let right = directions[(i + 1) % 4].1;
                for (shape, step) in [
                    ("straight", side),
                    ("outer_right", side & right),
                    ("inner_right", side | right),
                ] {
                    consider(
                        base | (step << shift),
                        Fit::Stair {
                            half,
                            facing,
                            shape,
                        },
                    );
                }
            }
        }
    }
    best.1
}

/// Uniform Catmull-Rom through b and c with neighbouring controls a and d.
pub fn catmull_rom([a, b, c, d]: [[f64; 3]; 4], t: f64) -> [f64; 3] {
    std::array::from_fn(|i| {
        let (a, b, c, d) = (a[i], b[i], c[i], d[i]);
        b + 0.5 * t * (c - a + t * (2. * a - 5. * b + 4. * c - d + t * (3. * (b - c) + d - a)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_masks() {
        assert_eq!(fit(|[_, y, _]| y > 0., true, true), Fit::Slab("top"));
        assert_eq!(
            fit(|[x, y, _]| y < 0. || x > 0., true, true),
            Fit::Stair {
                half: "bottom",
                facing: "east",
                shape: "straight"
            }
        );
        assert_eq!(fit(|[x, y, _]| y > 0. || x < 0., false, false), Fit::Cube);
    }
}
