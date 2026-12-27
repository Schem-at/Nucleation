//! The 3D preview: a voxel raycast over the block grid, and its camera.
//!
//! No GPU, no resource pack, no mesh — a ray per pixel walks the grid
//! (Amanatides–Woo, the same traversal the tick engine's explosion
//! line-of-sight uses) to the first occupied cell and shades it by entry
//! face with a touch of depth fog. A few hundred thousand cells render a
//! 640×480 frame in well under a frame's budget in release builds.
//!
//! Colours come from Blockpedia, with a stable hash for unknown textures.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use crate::model::VoxelGrid;

/// Where the preview is seen from. Angles are radians, zoom 1.0 fits the
/// build, and `pan` is a **world-space** offset of the orbit target — so a
/// panned view stays put while the camera orbits, instead of swinging with it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Camera {
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
    pub(crate) zoom: f32,
    pub(crate) pan: [f32; 3],
}

impl Camera {
    pub(crate) const HOME: Self = Self {
        yaw: 0.8,
        pitch: 0.5,
        zoom: 1.0,
        pan: [0.0; 3],
    };
    /// Where to start with a build of `dims`. A diagonal view suits a block;
    /// a track or a wall is better seen from beside its long side, only
    /// turned enough to keep some depth.
    pub(crate) fn home(dims: [f32; 3]) -> Self {
        const TURN: f32 = 0.35;
        let [x, _, z] = dims;
        let yaw = if x >= 2.0 * z {
            FRAC_PI_2 - TURN
        } else if z >= 2.0 * x {
            TURN
        } else {
            Self::HOME.yaw
        };
        Self { yaw, ..Self::HOME }
    }

    /// Just short of the pole, where "up" stops meaning anything.
    const MAX_PITCH: f32 = 1.45;

    pub(crate) fn orbited(self, yaw: f32, pitch: f32) -> Self {
        Self {
            yaw: self.yaw + yaw,
            pitch: (self.pitch + pitch).clamp(-Self::MAX_PITCH, Self::MAX_PITCH),
            ..self
        }
    }

    pub(crate) fn zoomed(self, factor: f32) -> Self {
        Self {
            zoom: (self.zoom * factor).clamp(0.2, 16.0),
            ..self
        }
    }

    /// Looking from a named direction, keeping zoom and pan.
    pub(crate) fn top_view(self) -> Self {
        self.facing(-FRAC_PI_2, Self::MAX_PITCH)
    }
    pub(crate) fn front_view(self) -> Self {
        self.facing(-FRAC_PI_2, 0.0)
    }
    pub(crate) fn side_view(self) -> Self {
        self.facing(0.0, 0.0)
    }
    /// The same view from the far side: a wall display is only worth looking
    /// at from the side its lamps are on.
    pub(crate) fn opposite(self) -> Self {
        self.facing(self.yaw + PI, self.pitch)
    }

    /// Whether both look the same way, however many turns apart.
    pub(crate) fn faces_like(self, other: Self) -> bool {
        let apart = (self.yaw - other.yaw).rem_euclid(TAU);
        apart.min(TAU - apart) < 0.01 && (self.pitch - other.pitch).abs() < 0.01
    }

    /// Slide the target across the image plane, by fractions of the pane:
    /// the view moves `across` to the right and `along` upwards.
    pub(crate) fn panned(self, dims: [f32; 3], aspect: f32, across: f32, along: f32) -> Self {
        let tall = 2.0 * tan_half() * distance(dims, self, aspect);
        let [_, right, up] = self.basis();
        // Past the edge of the build there is nothing to look at.
        let pan = std::array::from_fn(|axis| {
            let moved =
                self.pan[axis] + right[axis] * across * tall * aspect + up[axis] * along * tall;
            moved.clamp(-dims[axis] / 2.0, dims[axis] / 2.0)
        });
        Self { pan, ..self }
    }

    /// Which way the camera points, for finding the lit side of a wall.
    pub(crate) fn looking(self) -> &'static str {
        if self.pitch.abs() > 1.2 {
            return if self.pitch > 0.0 {
                "looking down"
            } else {
                "looking up"
            };
        }
        let quarter = (self.yaw / FRAC_PI_2).round().rem_euclid(4.0) as usize;
        [
            "looking east",
            "looking south",
            "looking west",
            "looking north",
        ][quarter % 4]
    }

    /// The yaw the GPU renderer calls this one, in degrees. It counts from
    /// the south and the other way round.
    #[cfg(any(test, feature = "render"))]
    pub(crate) fn gpu_yaw(self) -> f32 {
        (-self.yaw - FRAC_PI_2).to_degrees()
    }

    /// Turn to `yaw` the short way round, however many turns have gone by.
    pub(crate) fn facing(self, yaw: f32, pitch: f32) -> Self {
        let turns = ((self.yaw - yaw) / TAU).round();
        Self {
            yaw: yaw + turns * TAU,
            pitch,
            ..self
        }
    }

    /// One frame of easing towards `goal`; `true` once it has arrived. The
    /// step depends on elapsed time, not frame count, so a slow renderer
    /// draws fewer frames of the same movement rather than a longer one.
    pub(crate) fn ease(self, goal: Self, seconds: f32) -> (Self, bool) {
        let blend = 1.0 - (-14.0 * seconds.clamp(0.0, 0.25)).exp();
        let mix = |from: f32, to: f32| from + (to - from) * blend;
        let next = Self {
            yaw: mix(self.yaw, goal.yaw),
            pitch: mix(self.pitch, goal.pitch),
            zoom: mix(self.zoom.ln(), goal.zoom.ln()).exp(),
            pan: std::array::from_fn(|axis| mix(self.pan[axis], goal.pan[axis])),
        };
        let near = |a: f32, b: f32, slack: f32| (a - b).abs() < slack;
        let arrived = near(next.yaw, goal.yaw, 0.003)
            && near(next.pitch, goal.pitch, 0.003)
            && near(next.zoom.ln(), goal.zoom.ln(), 0.004)
            && (0..3).all(|axis| near(next.pan[axis], goal.pan[axis], 0.02));
        if arrived {
            (goal, true)
        } else {
            (next, false)
        }
    }

    /// The image plane's axes in world space: forward, right, up.
    pub(crate) fn basis(self) -> [[f32; 3]; 3] {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let forward = [cy * cp, -sp, sy * cp];
        let right = [-sy, 0.0, cy];
        let up = [
            right[1] * forward[2] - right[2] * forward[1],
            right[2] * forward[0] - right[0] * forward[2],
            right[0] * forward[1] - right[1] * forward[0],
        ];
        [forward, right, up]
    }
}

/// Vertical field of view. The GPU renderer's own, so textures arriving do
/// not move the picture.
const FIELD_OF_VIEW: f32 = 45.0;
/// Air around a build that fills the pane.
const MARGIN: f32 = 1.1;

fn tan_half() -> f32 {
    (FIELD_OF_VIEW.to_radians() / 2.0).tan()
}

/// How far back the eye must stand for a box of `dims`, seen past `offset`
/// from its centre, to leave `margin` around it in the pane (1.0 for none).
/// The box's corners decide it and not its diagonal: a flying machine's track
/// or a wall of lamps is nearly flat, and a sphere around either is mostly
/// empty.
fn fit(dims: [f32; 3], offset: [f32; 3], camera: Camera, aspect: f32, margin: f32) -> f32 {
    let basis = camera.basis();
    let tall = tan_half() / margin;
    let wide = tall * aspect;
    (0..8).fold(1.0f32, |furthest, corner| {
        let at: [f32; 3] = std::array::from_fn(|axis| {
            let side = if corner >> axis & 1 == 0 { -0.5 } else { 0.5 };
            dims[axis] * side - offset[axis]
        });
        let [depth, across, along] =
            basis.map(|way| (0..3).map(|axis| way[axis] * at[axis]).sum::<f32>());
        furthest
            .max(across.abs() / wide - depth)
            .max(along.abs() / tall - depth)
    })
}

/// How far the eye is from what it looks at. Panning does not change it.
pub(crate) fn distance(dims: [f32; 3], camera: Camera, aspect: f32) -> f32 {
    (fit(dims, [0.0; 3], camera, aspect, MARGIN) / camera.zoom.max(0.05)).max(2.0)
}

/// The GPU renderer fits the box around the *panned* target, so there a pan
/// would also zoom out, and then steps back by a tenth of the whole distance.
/// This is the zoom that makes it stand at [`distance`].
#[cfg(any(test, feature = "render"))]
pub(crate) fn gpu_zoom(dims: [f32; 3], camera: Camera, aspect: f32) -> f32 {
    const STEP_BACK: f32 = 1.1;
    fit(dims, camera.pan, camera, aspect, 1.0) * STEP_BACK / distance(dims, camera, aspect)
}

pub(crate) fn size(grid: &VoxelGrid) -> [f32; 3] {
    let (dx, dy, dz) = grid.dims;
    [dx as f32, dy as f32, dz as f32]
}

/// Half the diagonal of the build.
fn radius(grid: &VoxelGrid) -> f32 {
    let (dx, dy, dz) = grid.dims;
    ((dx * dx + dy * dy + dz * dz) as f32).sqrt() / 2.0
}

/// Lay a transparent frame over the screen's own background. Terminals
/// disagree about what lies behind a transparent pixel; an opaque one is the
/// same everywhere.
pub(crate) fn over_background(frame: &mut image::RgbaImage, (r, g, b): (u8, u8, u8)) {
    for pixel in frame.pixels_mut() {
        let alpha = u32::from(pixel.0[3]);
        for (channel, under) in pixel.0.iter_mut().zip([r, g, b]) {
            *channel =
                ((u32::from(*channel) * alpha + u32::from(under) * (255 - alpha)) / 255) as u8;
        }
        pixel.0[3] = 255;
    }
}

/// `0xRRGGBB` for a block name, using the same texture-derived average as
/// the palette tools.
pub(crate) fn block_color(name: &str) -> u32 {
    let qualified;
    let id = if name.contains(':') {
        name
    } else {
        qualified = format!("minecraft:{name}");
        &qualified
    };
    if let Some(color) =
        nucleation::blockpedia::get_block(id).and_then(|facts| facts.extras.color.as_ref())
    {
        let [r, g, b] = color.rgb;
        return (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
    }
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    // Stable FNV-ish hash → a muted but distinct colour. The same block is
    // the same colour in every build on every run.
    let mut h: u32 = 0x811c_9dc5;
    for b in short.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    let r = 96 + (h & 0x7f) as u8;
    let g = 96 + ((h >> 8) & 0x7f) as u8;
    let b = 96 + ((h >> 16) & 0x7f) as u8;
    (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
}

/// Cells smaller than this many pixels are drawn without outlines, which
/// would otherwise be all there is to see of them.
const OUTLINE_FROM: f32 = 6.0;

/// Render one frame of the grid, orbiting its centre, with `samples`² rays
/// averaged into each pixel. Two or three keep dust and rails from falling
/// between the pixels of a terminal that has few of them.
///
/// Returns RGBA with the background left transparent.
pub(crate) fn render(
    grid: &VoxelGrid,
    camera: Camera,
    width: u32,
    height: u32,
    samples: u32,
) -> image::RgbaImage {
    let dims = size(grid);
    let radius = radius(grid);
    let samples = samples.max(1);
    let [forward, right, up] = camera.basis();

    // Perspective, matching the GPU path: orthographic frames read as skewed
    // diagrams next to it. The pan is the same addition the GPU engine's
    // `target` gets, so the engines agree mid-drag and orbits revolve around
    // the panned point instead of swinging it.
    let aspect = width as f32 / height as f32;
    let distance = distance(dims, camera, aspect);
    let eye: [f32; 3] =
        std::array::from_fn(|axis| dims[axis] / 2.0 + camera.pan[axis] - forward[axis] * distance);
    let tan_half = tan_half();
    // How much of the world one pixel covers, per block of distance.
    let spread = 2.0 * tan_half / height as f32;

    let ray = |x: f32, y: f32| -> Option<[f32; 3]> {
        let u = (x / width as f32 - 0.5) * 2.0 * tan_half * aspect;
        let v = (0.5 - y / height as f32) * 2.0 * tan_half;
        let mut dir: [f32; 3] =
            std::array::from_fn(|axis| forward[axis] + right[axis] * u + up[axis] * v);
        let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        dir = dir.map(|d| d / norm);
        let (color, face, depth) = cast(grid, eye, dir, distance + radius * 4.0)?;
        let mut shade = match face {
            1 => 1.0,  // +y: lit from above
            4 => 0.55, // -y: undersides darkest
            0 | 3 => 0.82,
            _ => 0.68,
        } * (1.0
            - 0.25 * ((depth - distance + radius) / (radius * 2.0)).clamp(0.0, 1.0));
        // Darken the rim of each face, so that a wall of one block still
        // reads as blocks. Fades in with size rather than popping in.
        let pixel = spread * depth;
        let outline = ((1.0 / pixel - OUTLINE_FROM) / OUTLINE_FROM).clamp(0.0, 1.0);
        if outline > 0.0 {
            let rim = (0..3)
                .filter(|axis| *axis != usize::from(face % 3))
                .map(|axis| {
                    let along = (eye[axis] + dir[axis] * depth).rem_euclid(1.0);
                    along.min(1.0 - along)
                })
                .fold(1.0, f32::min);
            if rim < pixel * 0.5 {
                shade *= 1.0 - 0.35 * outline;
            }
        }
        Some([16, 8, 0].map(|shift| ((color >> shift) & 0xff) as f32 * shade))
    };
    let shade_row = |py: u32, row: &mut [u8]| {
        for (px, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (mut sum, mut hits) = ([0.0f32; 3], 0u32);
            for sample in 0..samples * samples {
                let within = |at: u32| (at as f32 + 0.5) / samples as f32;
                let x = px as f32 + within(sample % samples);
                let y = py as f32 + within(sample / samples);
                if let Some(color) = ray(x, y) {
                    sum = std::array::from_fn(|channel| sum[channel] + color[channel]);
                    hits += 1;
                }
            }
            if hits > 0 {
                let [r, g, b] = sum.map(|channel| (channel / hits as f32) as u8);
                *pixel = [r, g, b, (hits * 255 / (samples * samples)) as u8];
            }
        }
    };

    let mut out = image::RgbaImage::new(width, height);
    // Rays are independent, so a big frame splits across cores. A small one
    // is done before the threads would have started.
    let workers = if width * height * samples * samples < 40_000 {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
    };
    let rows_each = (height as usize).div_ceil(workers).max(1);
    let stride = width as usize * 4;
    let shade_row = &shade_row;
    std::thread::scope(|scope| {
        for (band, rows) in out.chunks_mut(stride * rows_each).enumerate() {
            let mut work = move || {
                for (index, row) in rows.chunks_exact_mut(stride).enumerate() {
                    shade_row((band * rows_each + index) as u32, row);
                }
            };
            if workers == 1 {
                work();
            } else {
                scope.spawn(work);
            }
        }
    });
    out
}

/// March from `start` along `dir` to the first occupied cell. Returns its
/// colour, which axis-face the ray entered through (0..5 = +x,+y,+z,-x,-y,-z
/// respectively of travel), and the distance travelled.
fn cast(grid: &VoxelGrid, start: [f32; 3], dir: [f32; 3], max_t: f32) -> Option<(u32, u8, f32)> {
    let (dx, dy, dz) = grid.dims;
    let dims = [dx as i64, dy as i64, dz as i64];

    // Clip to the grid's box first so the walk starts on the surface.
    let (mut t0, mut t1) = (0.0f32, max_t);
    let mut entered = None;
    for axis in 0..3 {
        if dir[axis].abs() < 1e-6 {
            if start[axis] < 0.0 || start[axis] > dims[axis] as f32 {
                return None;
            }
            continue;
        }
        let a = (0.0 - start[axis]) / dir[axis];
        let b = (dims[axis] as f32 - start[axis]) / dir[axis];
        if a.min(b) > t0 {
            t0 = a.min(b);
            entered = Some(axis);
        }
        t1 = t1.min(a.max(b));
    }
    if t0 > t1 {
        return None;
    }
    let enter = t0 + 1e-4;
    let pos = [
        start[0] + dir[0] * enter,
        start[1] + dir[1] * enter,
        start[2] + dir[2] * enter,
    ];
    let mut cell = [
        (pos[0].floor() as i64).clamp(0, dims[0] - 1),
        (pos[1].floor() as i64).clamp(0, dims[1] - 1),
        (pos[2].floor() as i64).clamp(0, dims[2] - 1),
    ];
    let mut t_max = [f32::INFINITY; 3];
    let mut t_delta = [f32::INFINITY; 3];
    let mut step = [0i64; 3];
    for axis in 0..3 {
        if dir[axis] > 1e-6 {
            step[axis] = 1;
            t_delta[axis] = 1.0 / dir[axis];
            t_max[axis] = enter + (cell[axis] as f32 + 1.0 - pos[axis]) / dir[axis];
        } else if dir[axis] < -1e-6 {
            step[axis] = -1;
            t_delta[axis] = -1.0 / dir[axis];
            t_max[axis] = enter + (pos[axis] - cell[axis] as f32) / -dir[axis];
        }
    }
    // The first block's face is the side of the box the ray came in through.
    // Started inside the box, the ray came through none, and its steepest axis
    // stands in.
    let mut last_axis = entered.unwrap_or_else(|| {
        (1..3).fold(0, |best, axis| {
            if dir[axis].abs() > dir[best].abs() {
                axis
            } else {
                best
            }
        })
    });
    let mut t = enter;
    loop {
        if cell[0] < 0
            || cell[1] < 0
            || cell[2] < 0
            || cell[0] >= dims[0]
            || cell[1] >= dims[1]
            || cell[2] >= dims[2]
        {
            return None;
        }
        let index = ((cell[1] as usize) * dz + cell[2] as usize) * dx + cell[0] as usize;
        let color = grid.cells[index];
        if color != 0 {
            let face = match (last_axis, step[last_axis] > 0) {
                (0, true) => 3,
                (0, false) => 0,
                (1, true) => 4,
                (1, false) => 1,
                (2, true) => 5,
                _ => 2,
            };
            return Some((color, face, t));
        }
        let axis = (0..3).fold(0, |best, a| if t_max[a] < t_max[best] { a } else { best });
        t = t_max[axis];
        if t > t1 {
            return None;
        }
        cell[axis] += step[axis];
        t_max[axis] += t_delta[axis];
        last_axis = axis;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_block() -> VoxelGrid {
        let mut cells = vec![0u32; 27];
        cells[13] = 0xff0000;
        VoxelGrid {
            dims: (3, 3, 3),
            cells,
        }
    }

    fn at(yaw: f32, pitch: f32) -> Camera {
        Camera {
            yaw,
            pitch,
            ..Camera::HOME
        }
    }

    /// A lone red cube must appear from every yaw — the camera orbits, the
    /// build stays.
    #[test]
    fn a_single_block_is_visible_from_every_angle() {
        let grid = one_block();
        for i in 0..8 {
            let yaw = i as f32 * std::f32::consts::FRAC_PI_4;
            let frame = render(&grid, at(yaw, 0.6), 64, 48, 1);
            let hit = frame.pixels().any(|p| p.0[3] != 0 && p.0[0] > p.0[2]);
            assert!(hit, "yaw step {i}: the block vanished");
        }
    }

    /// Faces shade differently: a top-down look is brighter than a
    /// bottom-up one of the same cube.
    #[test]
    fn top_faces_read_brighter_than_bottom_faces() {
        let grid = one_block();
        let brightest = |frame: &image::RgbaImage| {
            frame
                .pixels()
                .filter(|p| p.0[3] != 0)
                .map(|p| u32::from(p.0[0]))
                .max()
                .unwrap_or(0)
        };
        let above = brightest(&render(&grid, at(0.3, 1.2), 64, 48, 1));
        let below = brightest(&render(&grid, at(0.3, -1.2), 64, 48, 1));
        assert!(
            above > below,
            "top lighting must beat bottom lighting, got {above} vs {below}"
        );
    }

    /// Splitting a frame across threads must not change a pixel of it: every
    /// band has to know which rows it owns.
    #[test]
    fn a_large_frame_agrees_with_the_same_view_drawn_small() {
        let grid = one_block();
        let small = render(&grid, at(0.8, 0.5), 100, 75, 1);
        let large = render(&grid, at(0.8, 0.5), 500, 375, 1);
        let coverage = |frame: &image::RgbaImage| {
            let hit = frame.pixels().filter(|p| p.0[3] != 0).count();
            hit as f32 / (frame.width() * frame.height()) as f32
        };
        assert!((coverage(&small) - coverage(&large)).abs() < 0.01);
        // The centre of each 5×5 cell is the ray the small frame cast.
        let mut disagree = 0;
        for (x, y, pixel) in small.enumerate_pixels() {
            if large.get_pixel(x * 5 + 2, y * 5 + 2).0[3] != pixel.0[3] {
                disagree += 1;
            }
        }
        assert!(disagree < 10, "{disagree} pixels moved between bands");
    }

    /// The sides of a tall, narrow pane must not cut the build off.
    #[test]
    fn a_narrow_pane_still_fits_the_whole_build() {
        let grid = VoxelGrid {
            dims: (9, 1, 9),
            cells: vec![0x808080; 81],
        };
        let frame = render(&grid, at(0.4, 0.5), 40, 160, 1);
        let edge_hit =
            (0..160).any(|y| frame.get_pixel(0, y).0[3] != 0 || frame.get_pixel(39, y).0[3] != 0);
        assert!(!edge_hit, "the build runs off the side of the pane");
    }

    /// Which part of the frame a build covers: left, right, top, bottom, as
    /// fractions of it.
    fn extent(frame: &image::RgbaImage) -> [f32; 4] {
        let hit = |(_, _, p): &(u32, u32, &image::Rgba<u8>)| p.0[3] != 0;
        let (w, h) = (frame.width() as f32, frame.height() as f32);
        frame.enumerate_pixels().filter(hit).fold(
            [1.0f32, 0.0, 1.0, 0.0],
            |[l, r, t, b], (x, y, _)| {
                let (x, y) = (x as f32, y as f32);
                [
                    l.min(x / w),
                    r.max((x + 1.0) / w),
                    t.min(y / h),
                    b.max((y + 1.0) / h),
                ]
            },
        )
    }

    fn solid(dims: (usize, usize, usize)) -> VoxelGrid {
        VoxelGrid {
            dims,
            cells: vec![0x808080; dims.0 * dims.1 * dims.2],
        }
    }

    /// A 60-block track and a 128×128 display are both nearly flat. Fitted by
    /// their diagonal they sat in the middle of a mostly empty pane.
    #[test]
    fn long_tracks_and_wide_displays_fill_the_pane_without_leaving_it() {
        for dims in [(70, 12, 16), (128, 128, 2), (2, 128, 128), (128, 1, 128)] {
            let grid = solid(dims);
            // Seen at an angle, the near corner reaches the edge of the pane
            // before the far one does, so less of it can be filled.
            for (camera, least) in [
                (Camera::home(size(&grid)), 0.6),
                (Camera::HOME.front_view(), 0.8),
                (Camera::HOME.side_view(), 0.8),
                (Camera::HOME.top_view(), 0.8),
            ] {
                for (width, height) in [(200, 110), (90, 120)] {
                    let [left, right, top, bottom] =
                        extent(&render(&grid, camera, width, height, 3));
                    let filled = (right - left).max(bottom - top);
                    let place = format!("{dims:?} {camera:?} {width}×{height}");
                    assert!(filled > least, "{place}: only {filled} of the pane");
                    assert!(
                        left > 0.0 && right < 1.0 && top > 0.0 && bottom < 1.0,
                        "{place}: runs off the pane"
                    );
                }
            }
        }
    }

    /// Panning follows the image plane at any zoom, stops at the end of the
    /// build, and never changes the distance.
    #[test]
    fn panning_walks_along_a_track_and_stops_at_its_end() {
        let dims = [70.0, 12.0, 16.0];
        let mut camera = Camera::HOME.front_view().zoomed(4.0);
        let before = distance(dims, camera, 2.0);
        let once = camera.panned(dims, 2.0, 0.25, 0.0);
        let [_, right, _] = camera.basis();
        assert!(once.pan[0] * right[0] > 0.0, "to the right: {:?}", once.pan);
        assert!(once.pan[0].abs() < 35.0, "in steps, not one jump");
        for _ in 0..50 {
            camera = camera.panned(dims, 2.0, 0.25, 0.0);
        }
        assert_eq!(camera.pan[0].abs(), 35.0);
        assert_eq!(distance(dims, camera, 2.0), before);
    }

    /// Textures replace the flat preview while someone is looking at it, so
    /// both cameras have to stand in the same place.
    #[cfg(feature = "render")]
    #[test]
    fn the_gpu_camera_sees_what_the_raycaster_sees() {
        use nucleation::rendering::camera::{compute_view_proj, project_point, CameraConfig};
        let dims = [70.0f32, 12.0, 16.0];
        let (width, height) = (400, 220);
        let aspect = width as f32 / height as f32;
        for camera in [
            Camera::HOME,
            Camera::HOME.front_view(),
            Camera::HOME.side_view().zoomed(2.0),
            Camera {
                pan: [20.0, 3.0, -4.0],
                ..Camera::HOME.zoomed(3.0)
            },
        ] {
            let middle: [f32; 3] = std::array::from_fn(|a| dims[a] / 2.0 + camera.pan[a]);
            let config = CameraConfig {
                yaw_deg: camera.gpu_yaw(),
                pitch_deg: camera.pitch.to_degrees(),
                zoom: gpu_zoom(dims, camera, aspect),
                fov_deg: FIELD_OF_VIEW,
                target: Some(middle),
                ..CameraConfig::default()
            };
            let (matrix, _) = compute_view_proj([0.0; 3], dims, aspect, &config);
            let [forward, right, up] = camera.basis();
            let far = distance(dims, camera, aspect);
            // A point near the target, off every axis.
            let nudge = [1.5f32, 2.0, -1.0];
            let along = |way: [f32; 3]| (0..3).map(|a| way[a] * nudge[a]).sum::<f32>();
            let depth = (far + along(forward)) * tan_half();
            let ours = (
                (along(right) / (depth * aspect) * 0.5 + 0.5) * width as f32,
                (0.5 - along(up) / depth * 0.5) * height as f32,
            );
            let point = std::array::from_fn(|a| middle[a] + nudge[a]);
            let theirs = project_point(&matrix, point, width, height).expect("in front");
            assert!(
                (ours.0 - theirs.0).abs() < 0.5 && (ours.1 - theirs.1).abs() < 0.5,
                "{camera:?}: {ours:?} vs {theirs:?}"
            );
        }
    }

    /// Close up, a wall of one colour shows its blocks; from afar the lines
    /// would be noise, and are left out.
    #[test]
    fn block_outlines_show_up_close_and_fade_from_afar() {
        let colours = |grid: &VoxelGrid| {
            let frame = render(grid, Camera::HOME.front_view(), 200, 200, 1);
            let mut seen: Vec<u8> = frame
                .pixels()
                .filter(|p| p.0[3] != 0)
                .map(|p| p.0[0])
                .collect();
            seen.sort_unstable();
            i32::from(seen[seen.len() - 1]) - i32::from(seen[0])
        };
        assert!(colours(&solid((8, 8, 1))) > 20);
        assert!(colours(&solid((128, 128, 1))) < 8);
    }

    /// A line of dust one pixel in three wide must not come and go along its
    /// length.
    #[test]
    fn averaging_rays_keeps_thin_lines_whole() {
        let mut cells = vec![0u32; 128 * 128];
        cells[64 * 128..65 * 128].fill(0xff_ff_ff);
        let grid = VoxelGrid {
            dims: (128, 128, 1),
            cells,
        };
        let covered = |samples| {
            let frame = render(&grid, Camera::HOME.front_view(), 40, 40, samples);
            let [left, right, ..] = extent(&frame);
            right - left
        };
        assert!(covered(4) > 0.8, "{}", covered(4));
    }

    #[test]
    fn a_view_from_the_other_side_is_half_a_turn_away() {
        let front = Camera::HOME.front_view();
        let back = front.opposite();
        assert!(!back.faces_like(front) && back.opposite().faces_like(front));
        assert!(front.orbited(3.0 * TAU, 0.0).faces_like(front));
    }

    #[test]
    fn easing_arrives_and_is_independent_of_frame_rate() {
        let goal = Camera::HOME.orbited(1.0, 0.3).zoomed(2.0);
        let (mut camera, mut frames) = (Camera::HOME, 0);
        loop {
            let (next, arrived) = camera.ease(goal, 1.0 / 60.0);
            camera = next;
            frames += 1;
            assert!(frames < 120, "never settled: {camera:?}");
            if arrived {
                break;
            }
        }
        assert_eq!(camera, goal);

        let (once, _) = Camera::HOME.ease(goal, 0.1);
        let (half, _) = Camera::HOME.ease(goal, 0.05);
        let (twice, _) = half.ease(goal, 0.05);
        assert!((once.yaw - twice.yaw).abs() < 1e-3);
        assert!((once.zoom - twice.zoom).abs() < 1e-3);
    }

    #[test]
    fn named_views_turn_the_short_way_round() {
        let spun = Camera::HOME.orbited(5.0 * TAU, 0.0);
        let side = spun.side_view();
        assert!((side.yaw - spun.yaw).abs() <= std::f32::consts::PI + 1e-3);
        assert_eq!(side.pitch, 0.0);
        assert!(spun.top_view().pitch > 1.4);
    }

    #[test]
    fn transparent_pixels_take_the_background_and_opaque_ones_keep_theirs() {
        let mut frame = image::RgbaImage::new(2, 1);
        frame.put_pixel(1, 0, image::Rgba([200, 10, 20, 255]));
        over_background(&mut frame, (13, 17, 23));
        assert_eq!(frame.get_pixel(0, 0).0, [13, 17, 23, 255]);
        assert_eq!(frame.get_pixel(1, 0).0, [200, 10, 20, 255]);
    }
}
