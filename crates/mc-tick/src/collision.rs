//! Collision geometry for the 1.20.x server. A box can start *inside* a
//! solid voxel. VoxelShape.collideX walks occupied grid cells starting at
//! the next plane, even if both sides of the plane are solid. Consequently
//! a single bounding box is insufficient even for soul sand. The partition
//! planes below come from getCoords, the occupied parts from toAabbs in
//! DoorCapture (1.20.1, 1.20.2 and 1.20.4). Coordinates are sixteenths.
use crate::piston::{head_shape_boxes, retracting_base_box, ShapeBox};
use crate::pos::{Dir, Pos};
use crate::state::{StateId, StateRegistry};
use crate::vanilla::Descriptor;

#[derive(Debug, Default)]
pub(crate) struct Shape {
    pub(crate) parts: Vec<ShapeBox>,
    pub(crate) slow: bool,
    // Split in the direction of movement only. This represents the same
    // occupied space on each axis without a Cartesian product of planes.
    pub(crate) slices: [Vec<ShapeBox>; 3],
}

impl Shape {
    fn add(&mut self, [x, y, z, xx, yy, zz]: [i8; 6]) {
        self.parts.push((
            [x, y, z].map(|c| f64::from(c) / 16.0),
            [xx, yy, zz].map(|c| f64::from(c) / 16.0),
        ));
    }

    fn split(&mut self, axis: usize, planes: &[i8]) {
        for &(mut lo, mut hi) in &self.parts {
            let top = hi[axis];
            for &plane in planes {
                let c = f64::from(plane) / 16.0;
                if c <= lo[axis] || c >= top {
                    continue;
                }
                hi[axis] = c;
                self.slices[axis].push((lo, hi));
                lo[axis] = c;
            }
            hi[axis] = top;
            self.slices[axis].push((lo, hi));
        }
    }

    fn rim(&mut self, base: i8) {
        self.add([0, base, 0, 2, 16, 16]);
        self.add([2, base, 0, 16, 16, 2]);
        self.add([2, base, 14, 16, 16, 16]);
        self.add([14, base, 2, 16, 16, 14]);
    }

    /// A cart can query the same in-flight piston many times within a
    /// single step. Share the twelve head grids across all simulations.
    pub(crate) fn head(facing: Dir, short: bool) -> &'static Self {
        static HEADS: std::sync::OnceLock<[Shape; 12]> = std::sync::OnceLock::new();
        let table = HEADS.get_or_init(|| {
            std::array::from_fn(|i| Self::build_head(crate::pos::ALL_DIRS[i / 2], i % 2 != 0))
        });
        &table[2 * facing as usize + usize::from(short)]
    }

    fn build_head(facing: Dir, short: bool) -> Self {
        let mut shape = Shape::default();
        if facing == Dir::Up {
            // toAabbs coalesces the vertical column through the top plate.
            // This removes the interior leading face of an upward sweep.
            shape.add([6, if short { 0 } else { -4 }, 6, 10, 16, 10]);
            shape.add([0, 12, 0, 6, 16, 16]);
            shape.add([6, 12, 0, 16, 16, 6]);
            shape.add([6, 12, 10, 16, 16, 16]);
            shape.add([10, 12, 6, 16, 16, 10]);
        } else {
            shape.parts.extend(head_shape_boxes(facing, short));
        }
        let along = facing.axis() as usize;
        for axis in 0..3 {
            let planes: &[i8] = if axis == along {
                &[0, 4, 8, 12, 16]
            } else if facing == Dir::Up {
                &[2, 4, 6, 8, 10, 12, 14]
            } else {
                &[6, 10]
            };
            shape.split(axis, planes);
        }
        shape
    }

    pub(crate) fn from_descriptor(d: &Descriptor) -> Self {
        let mut s = Self::default();
        let eighths: &[i8] = &[2, 4, 6, 8, 10, 12, 14];
        let quarters: &[i8] = &[4, 8, 12];
        let mut grid: [&[i8]; 3] = [&[]; 3];
        let facing = d.facing().unwrap_or(Dir::North);
        let axis = facing.axis() as usize;
        match d.name.as_str() {
            "minecraft:repeater" | "minecraft:comparator" => s.add([0, 0, 0, 16, 2, 16]),
            "minecraft:soul_sand" => {
                s.slow = true;
                s.add([0, 0, 0, 16, 14, 16]);
                grid[1] = eighths;
            }
            "minecraft:chest" | "minecraft:trapped_chest" if d.get("type") == Some("single") => {
                s.add([1, 0, 1, 15, 14, 15])
            }
            "minecraft:composter" => {
                s.add([0, 0, 0, 16, 2, 16]);
                s.rim(2);
                grid = [eighths; 3];
            }
            "minecraft:hopper" if axis != 1 => {
                s.add([4, 4, 4, 12, 10, 12]);
                s.add([0, 10, 0, 16, 11, 16]);
                s.add(match facing {
                    Dir::West => [0, 4, 6, 4, 8, 10],
                    Dir::East => [12, 4, 6, 16, 8, 10],
                    Dir::North => [6, 4, 0, 10, 8, 4],
                    _ => [6, 4, 12, 10, 8, 16],
                });
                s.rim(11);
                grid = [eighths, &[4, 8, 10, 11, 12], eighths];
                grid[axis] = &[2, 4, 8, 12, 14];
            }
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil" => {
                s.add([2, 0, 2, 14, 4, 14]);
                s.add([4, 4, 3, 12, 5, 13]);
                s.add([6, 5, 4, 10, 10, 12]);
                s.add([3, 10, 0, 13, 16, 16]);
                if axis == 0 {
                    for (lo, hi) in &mut s.parts {
                        lo.swap(0, 2);
                        hi.swap(0, 2);
                    }
                }
                grid = [
                    &[2, 3, 4, 6, 8, 10, 12, 13, 14],
                    &[4, 5, 8, 10, 12],
                    &[2, 3, 4, 6, 8, 10, 12, 13, 14],
                ];
            }
            n if n.ends_with("_trapdoor") => {
                s.add(if d.flag("open") {
                    match facing {
                        Dir::West => [13, 0, 0, 16, 16, 16],
                        Dir::East => [0, 0, 0, 3, 16, 16],
                        Dir::South => [0, 0, 0, 16, 16, 3],
                        _ => [0, 0, 13, 16, 16, 16],
                    }
                } else if d.get("half") == Some("top") {
                    [0, 13, 0, 16, 16, 16]
                } else {
                    [0, 0, 0, 16, 3, 16]
                });
            }
            n if n.ends_with("_fence") || n.ends_with("_pane") || n == "minecraft:iron_bars" => {
                let (l, h, y) = if n.ends_with("_fence") {
                    (6, 10, 24)
                } else {
                    (7, 9, 16)
                };
                let x = if d.flag("west") { 0 } else { l };
                let xx = if d.flag("east") { 16 } else { h };
                let z = if d.flag("north") { 0 } else { l };
                let zz = if d.flag("south") { 16 } else { h };
                if x != l || xx != h || (z == l && zz == h) {
                    s.add([x, 0, l, xx, y, h]);
                }
                if z != l || zz != h {
                    s.add([l, 0, z, h, y, zz]);
                }
            }
            "minecraft:piston" | "minecraft:sticky_piston" if d.flag("extended") => {
                s.parts
                    .push(retracting_base_box(Pos::new(0, 0, 0), facing.opposite()));
                grid[axis] = quarters;
            }
            "minecraft:piston_head" => return Self::build_head(facing, d.flag("short")),
            _ => return s,
        }
        for (axis, planes) in grid.into_iter().enumerate() {
            s.split(axis, planes);
        }
        s
    }
}

pub(crate) fn shapes(registry: &StateRegistry) -> Vec<Shape> {
    (0..registry.len())
        .map(|i| {
            let desc = registry.descriptor(StateId(i as u16)).unwrap_or_default();
            Shape::from_descriptor(&Descriptor::parse(desc))
        })
        .collect()
}
