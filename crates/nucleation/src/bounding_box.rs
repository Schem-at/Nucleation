use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BoundingBox {
    pub min: (i32, i32, i32),
    pub max: (i32, i32, i32),
}

impl BoundingBox {
    pub fn new(min: (i32, i32, i32), max: (i32, i32, i32)) -> Self {
        BoundingBox { min, max }
    }

    pub fn contains(&self, point: (i32, i32, i32)) -> bool {
        point.0 >= self.min.0
            && point.0 <= self.max.0
            && point.1 >= self.min.1
            && point.1 <= self.max.1
            && point.2 >= self.min.2
            && point.2 <= self.max.2
    }

    pub fn intersects(&self, other: &BoundingBox) -> bool {
        self.min.0 <= other.max.0
            && self.max.0 >= other.min.0
            && self.min.1 <= other.max.1
            && self.max.1 >= other.min.1
            && self.min.2 <= other.max.2
            && self.max.2 >= other.min.2
    }

    pub fn intersects_range(
        &self,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        max_x: i32,
        max_y: i32,
        max_z: i32,
    ) -> bool {
        !(self.max.0 < min_x
            || self.min.0 >= max_x
            || self.max.1 < min_y
            || self.min.1 >= max_y
            || self.max.2 < min_z
            || self.min.2 >= max_z)
    }

    /// The overlap of two boxes, or `None` when they are disjoint (or either
    /// box is inverted on some axis).
    pub fn intersection(&self, other: &BoundingBox) -> Option<BoundingBox> {
        let min = (
            self.min.0.max(other.min.0),
            self.min.1.max(other.min.1),
            self.min.2.max(other.min.2),
        );
        let max = (
            self.max.0.min(other.max.0),
            self.max.1.min(other.max.1),
            self.max.2.min(other.max.2),
        );
        (min.0 <= max.0 && min.1 <= max.1 && min.2 <= max.2).then_some(BoundingBox { min, max })
    }

    pub fn union(&self, other: &BoundingBox) -> BoundingBox {
        BoundingBox {
            min: (
                self.min.0.min(other.min.0),
                self.min.1.min(other.min.1),
                self.min.2.min(other.min.2),
            ),
            max: (
                self.max.0.max(other.max.0),
                self.max.1.max(other.max.1),
                self.max.2.max(other.max.2),
            ),
        }
    }

    /// Index of a cell inside the box, x fastest, then z, then y.
    pub fn coords_to_index(&self, x: i32, y: i32, z: i32) -> usize {
        let (width, _, length) = self.extents();
        let delta = |value: i32, min: i32| i128::from(value) - i128::from(min);
        let (width, length) = (i128::from(width), i128::from(length));
        let row = delta(z, self.min.2) + delta(y, self.min.1) * length;
        (delta(x, self.min.0) + row * width) as usize
    }

    /// Inverse of [`Self::coords_to_index`].
    pub fn index_to_coords(&self, index: usize) -> (i32, i32, i32) {
        let (width, _, length) = self.extents();
        let (index, width, length) = (index as i128, i128::from(width), i128::from(length));
        let row = index / width;
        let at = |min: i32, delta: i128| (i128::from(min) + delta) as i32;
        (
            at(self.min.0, index % width),
            at(self.min.1, row / length),
            at(self.min.2, row % length),
        )
    }

    /// Exact size along each axis. A box can span up to 2^32 cells, one more
    /// bit than [`Self::get_dimensions`] can report.
    pub fn extents(&self) -> (i64, i64, i64) {
        let extent = |min: i32, max: i32| i64::from(max) - i64::from(min) + 1;
        (
            extent(self.min.0, self.max.0),
            extent(self.min.1, self.max.1),
            extent(self.min.2, self.max.2),
        )
    }

    /// Size along each axis, saturating at the `i32` limits. Use
    /// [`Self::extents`] where a box may span 2^31 cells or more.
    pub fn get_dimensions(&self) -> (i32, i32, i32) {
        let saturate = |extent: i64| extent.clamp(i32::MIN.into(), i32::MAX.into()) as i32;
        let (width, height, length) = self.extents();
        (saturate(width), saturate(height), saturate(length))
    }

    pub fn to_position_and_size(&self) -> ((i32, i32, i32), (i32, i32, i32)) {
        (self.min, self.get_dimensions())
    }

    pub fn try_from_position_and_size(
        position: (i32, i32, i32),
        size: (i32, i32, i32),
    ) -> Result<Self, String> {
        fn endpoint(position: i32, size: i32) -> Option<i32> {
            let inclusive_delta = size - size.signum();
            position.checked_add(inclusive_delta)
        }

        let end = (
            endpoint(position.0, size.0)
                .ok_or_else(|| "Bounding box X endpoint overflow".to_string())?,
            endpoint(position.1, size.1)
                .ok_or_else(|| "Bounding box Y endpoint overflow".to_string())?,
            endpoint(position.2, size.2)
                .ok_or_else(|| "Bounding box Z endpoint overflow".to_string())?,
        );
        Ok(BoundingBox::new(
            (
                position.0.min(end.0),
                position.1.min(end.1),
                position.2.min(end.2),
            ),
            (
                position.0.max(end.0),
                position.1.max(end.1),
                position.2.max(end.2),
            ),
        ))
    }

    pub fn from_position_and_size(position: (i32, i32, i32), size: (i32, i32, i32)) -> Self {
        Self::try_from_position_and_size(position, size)
            .expect("bounding box position and size exceed i32 coordinates")
    }

    /// Number of cells, saturating at `u64::MAX`. An inverted box holds none.
    pub fn volume(&self) -> u64 {
        let (width, height, length) = self.extents();
        [width, height, length]
            .into_iter()
            .map(|extent| extent.max(0) as u64)
            .fold(1, u64::saturating_mul)
    }
}

#[cfg(test)]
mod tests {
    use super::BoundingBox;

    #[test]
    fn one_cell_boxes_are_valid_at_signed_endpoints() {
        let min = BoundingBox::from_position_and_size((i32::MIN, 0, 0), (1, 1, 1));
        assert_eq!(min.min, (i32::MIN, 0, 0));
        assert_eq!(min.max, (i32::MIN, 0, 0));

        let max = BoundingBox::from_position_and_size((i32::MAX, 0, 0), (1, 1, 1));
        assert_eq!(max.min, (i32::MAX, 0, 0));
        assert_eq!(max.max, (i32::MAX, 0, 0));
    }

    #[test]
    fn dimensions_saturate_when_corners_are_2_pow_31_apart() {
        // One cell short of the limit is still exact.
        let fits = BoundingBox::new((-1, 0, 0), (i32::MAX - 2, 0, 0));
        assert_eq!(fits.get_dimensions(), (i32::MAX, 1, 1));

        for (min, max, extent) in [
            (0, i32::MAX, 1i64 << 31),
            (-(1 << 30), 1 << 30, (1 << 31) + 1),
            (i32::MIN, i32::MAX, 1 << 32),
        ] {
            let x = BoundingBox::new((min, 5, -3), (max, 6, -1));
            let y = BoundingBox::new((5, min, -3), (6, max, -1));
            let z = BoundingBox::new((5, -3, min), (6, -1, max));
            assert_eq!(x.get_dimensions(), (i32::MAX, 2, 3));
            assert_eq!(y.get_dimensions(), (2, i32::MAX, 3));
            assert_eq!(z.get_dimensions(), (2, 3, i32::MAX));
            assert_eq!(x.extents(), (extent, 2, 3));
            assert_eq!(y.extents(), (2, extent, 3));
            assert_eq!(z.extents(), (2, 3, extent));
            assert_eq!(x.to_position_and_size(), (x.min, (i32::MAX, 2, 3)));
            for bounds in [x, y, z] {
                assert_eq!(bounds.volume(), extent as u64 * 6);
            }
        }
    }

    #[test]
    fn volume_saturates_and_ignores_inverted_boxes() {
        let all = BoundingBox::new(
            (i32::MIN, i32::MIN, i32::MIN),
            (i32::MAX, i32::MAX, i32::MAX),
        );
        assert_eq!(all.volume(), u64::MAX);

        assert_eq!(BoundingBox::new((0, 0, 0), (-1, 4, 4)).volume(), 0);
        let inverted = BoundingBox::new((i32::MAX, 0, 0), (i32::MIN, 0, 0));
        assert_eq!(inverted.volume(), 0);
        assert_eq!(inverted.get_dimensions(), (i32::MIN, 1, 1));
    }

    #[test]
    fn cell_indices_round_trip_across_the_whole_coordinate_range() {
        let small = BoundingBox::new((-1, 10, 4), (1, 13, 5));
        for index in 0..small.volume() as usize {
            let (x, y, z) = small.index_to_coords(index);
            assert!(small.contains((x, y, z)));
            assert_eq!(small.coords_to_index(x, y, z), index);
        }
        assert_eq!(small.index_to_coords(3 * 2 + 3 + 1), (0, 11, 5));

        let wide = BoundingBox::new((i32::MIN, 0, i32::MIN), (i32::MAX, 0, 0));
        for cell in [wide.min, wide.max, (0, 0, -7), (i32::MAX, 0, i32::MIN)] {
            let (x, y, z) = cell;
            assert_eq!(wide.index_to_coords(wide.coords_to_index(x, y, z)), cell);
        }
    }
}
