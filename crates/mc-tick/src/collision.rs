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
    pub(crate) cactus: bool,
    /// True if any part extends outside `[0.0, 1.0]^3` (e.g. fence height 1.5
    /// or non-short piston head arm `-0.25..1.25`). Only protruding shapes can
    /// collide from the 1-cell halo outside the core swept box.
    pub(crate) protrudes: bool,
    // Split in the direction of movement only. This represents the same
    // occupied space on each axis without a Cartesian product of planes.
    pub(crate) slices: [Vec<ShapeBox>; 3],
}

/// Entity.getBlockSpeedFactor applies even to a blocked piston shove.
/// A supported cart can stand on the edge of a slower block whose cell
/// does not contain its centre. Probe the thin layer at its feet and choose
/// the nearest actual support before falling back to the centre column.
pub(crate) fn cart_speed_factor(
    world: &crate::World,
    shapes: &[Shape],
    solidity: &[bool],
    pos: [f64; 3],
    on_ground: bool,
    landed: impl Fn(Pos) -> Option<StateId>,
) -> f64 {
    let at = |p| shapes.get(world.get(p).raw() as usize);
    let feet = Pos::new(
        pos[0].floor() as i32,
        pos[1].floor() as i32,
        pos[2].floor() as i32,
    );
    let slow = f64::from(0.4_f32);
    if at(feet).is_some_and(|s| s.slow) {
        return slow;
    }
    let y = (pos[1] - f64::from(0.500001_f32)).floor() as i32;
    let mut below = Pos::new(feet.x, y, feet.z);
    if on_ground {
        let (min, max) = crate::minecart::cart_aabb(pos);
        let mut nearest = f64::INFINITY;
        for x in min[0].floor() as i32..=max[0].floor() as i32 {
            for z in min[2].floor() as i32..=max[2].floor() as i32 {
                let cell = Pos::new(x, y, z);
                let state = landed(cell).unwrap_or_else(|| world.get(cell)).raw() as usize;
                let Some(shape) = shapes.get(state) else {
                    continue;
                };
                let base = [x, y, z].map(f64::from);
                let full = shape.parts.is_empty() && solidity.get(state) == Some(&true);
                if full
                    || shape.parts.iter().any(|(lo, hi)| {
                        lo[1] + base[1] < pos[1]
                            && hi[1] + base[1] > pos[1] - 1e-6
                            && [0, 2].into_iter().all(|axis| {
                                lo[axis] + base[axis] < max[axis]
                                    && hi[axis] + base[axis] > min[axis]
                            })
                    })
                {
                    let d = (pos[0] - base[0] - 0.5).powi(2) + (pos[2] - base[2] - 0.5).powi(2);
                    if d < nearest {
                        nearest = d;
                        below = cell;
                    }
                }
            }
        }
    }
    if at(below).is_some_and(|s| s.slow) {
        slow
    } else {
        1.0
    }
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
        shape.protrudes = shape.parts.iter().any(|&(lo, hi)| {
            lo[0] < 0.0 || lo[1] < 0.0 || lo[2] < 0.0 || hi[0] > 1.0 || hi[1] > 1.0 || hi[2] > 1.0
        });
        shape
    }

    pub(crate) fn from_descriptor(d: &Descriptor) -> Self {
        let mut s = Self::default();
        let eighths: &[i8] = &[2, 4, 6, 8, 10, 12, 14];
        let quarters: &[i8] = &[4, 8, 12];
        let mut grid: [&[i8]; 3] = [&[]; 3];
        let facing = d.facing().unwrap_or(Dir::North);
        let axis = facing.axis() as usize;
        let physics = d.physics();
        match d.name.as_str() {
            "minecraft:repeater" | "minecraft:comparator" => s.add([0, 0, 0, 16, 2, 16]),
            "minecraft:soul_sand" => {
                s.slow = true;
                s.add([0, 0, 0, 16, 14, 16]);
                grid[1] = eighths;
            }
            "minecraft:honey_block" => {
                s.slow = true;
                s.add([1, 0, 1, 15, 15, 15]);
            }
            "minecraft:cactus" => {
                s.cactus = true;
                s.add([1, 0, 1, 15, 15, 15]);
            }
            "minecraft:chest" | "minecraft:trapped_chest" if d.get("type") == Some("single") => {
                s.add([1, 0, 1, 15, 14, 15])
            }
            "minecraft:wither_skeleton_skull" => {
                s.add([4, 0, 4, 12, 8, 12]);
                grid = [quarters, &[8], quarters];
            }
            "minecraft:cauldron" => {
                // A dry basin rests on four L-shaped feet, then the floor
                // occupies 3/16..4/16 and the rim rises to a full block.
                for x in [0, 12] {
                    for z in [0, 12] {
                        let xx = if x == 0 { 0 } else { 14 };
                        let zz = if z == 0 { 0 } else { 14 };
                        s.add([x, 0, zz, x + 4, 3, zz + 2]);
                        s.add([xx, 0, z, xx + 2, 3, z + 4]);
                    }
                }
                s.add([0, 3, 0, 16, 4, 16]);
                s.rim(4);
                grid = [eighths, &[3, 4, 8, 12], eighths];
            }
            "minecraft:composter" => {
                s.add([0, 0, 0, 16, 2, 16]);
                s.rim(2);
                grid = [eighths; 3];
            }
            _ if physics.is_some_and(|p| p.has_tag("minecraft:slabs")) => match d.get("type") {
                Some("bottom") => s.add([0, 0, 0, 16, 8, 16]),
                Some("top") => s.add([0, 8, 0, 16, 16, 16]),
                _ => return s,
            },
            "minecraft:hopper" if facing == Dir::Down => {
                s.add([6, 0, 6, 10, 4, 10]);
                s.add([4, 4, 4, 12, 10, 12]);
                s.add([0, 10, 0, 16, 11, 16]);
                s.rim(11);
                let horizontal: &[i8] = &[2, 4, 6, 10, 12, 14];
                grid = [horizontal, &[4, 10, 11], horizontal];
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
            _ if physics.is_some_and(|p| p.has_tag("minecraft:trapdoors")) => {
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
            _ if physics.is_some_and(|p| p.has_tag("minecraft:doors")) => {
                let closed = !d.flag("open");
                let hinge_right = d.get("hinge") == Some("right");
                let south = [0, 0, 0, 16, 16, 3];
                let north = [0, 0, 13, 16, 16, 16];
                let west = [13, 0, 0, 16, 16, 16];
                let east = [0, 0, 0, 3, 16, 16];
                s.add(match facing {
                    Dir::South => if closed { south } else if hinge_right { east } else { west },
                    Dir::West => if closed { west } else if hinge_right { south } else { north },
                    Dir::East => if closed { east } else if hinge_right { north } else { south },
                    _ => if closed { north } else if hinge_right { west } else { east },
                });
            }
            _ if d.name == "minecraft:candle" || d.name.ends_with("_candle") => {
                let candles = d.get("candles").and_then(|v| v.parse::<u8>().ok()).unwrap_or(1);
                s.add(match candles {
                    1 => [7, 0, 7, 9, 6, 9],
                    2 => [5, 0, 6, 11, 6, 9],
                    3 => [5, 0, 6, 10, 6, 11],
                    _ => [5, 0, 5, 11, 6, 10],
                });
            }
            _ if physics.is_some_and(|p| {
                matches!(
                    p.kind(),
                    "minecraft:fence" | "minecraft:iron_bars" | "minecraft:stained_glass_pane"
                        | "minecraft:weathering_copper_bar"
                )
            }) => {
                let (l, h, y) = if physics.is_some_and(|p| p.kind() == "minecraft:fence") {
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
            n if n == "minecraft:end_rod"
                || n == "minecraft:lightning_rod"
                || n.ends_with("_lightning_rod") =>
            {
                match axis {
                    0 => s.add([0, 6, 6, 16, 10, 10]),
                    1 => s.add([6, 0, 6, 10, 16, 10]),
                    _ => s.add([6, 6, 0, 10, 10, 16]),
                }
            }
            "minecraft:chain" | "minecraft:iron_chain" => {
                let (lo, hi) = match d.get("axis") {
                    Some("x") => ([0.0, 6.5 / 16.0, 6.5 / 16.0], [1.0, 9.5 / 16.0, 9.5 / 16.0]),
                    Some("z") => ([6.5 / 16.0, 6.5 / 16.0, 0.0], [9.5 / 16.0, 9.5 / 16.0, 1.0]),
                    _ => ([6.5 / 16.0, 0.0, 6.5 / 16.0], [9.5 / 16.0, 1.0, 9.5 / 16.0]),
                };
                s.parts.push((lo, hi));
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
        s.protrudes = s.parts.iter().any(|&(lo, hi)| {
            lo[0] < 0.0 || lo[1] < 0.0 || lo[2] < 0.0 || hi[0] > 1.0 || hi[1] > 1.0 || hi[2] > 1.0
        });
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
