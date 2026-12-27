//! Dense 3D signed distance grid backing [`super::Field::from_schematic`] and
//! [`super::Field::from_glb_bytes`].
//!
//! Uses the linear-time separable 3D Euclidean Distance Transform
//! (Felzenszwalb & Huttenlocher, 2012) to compute exact signed distances from
//! any binary solid voxel mask in O(W · H · D), then evaluates with smooth
//! trilinear interpolation, analytic `Dual3` gradients, and conservative box
//! intervals.

use super::expr::Dual3;
use super::interval::{Interval, Interval3};
use super::Aabb;
use std::hash::{Hash, Hasher};

#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;

const EDT_INF: f32 = 1.0e20f32;
const EDT_TILE_X: usize = 16;
#[cfg(not(target_arch = "wasm32"))]
const EDT_PARALLEL_THRESHOLD: usize = 32_768;
#[cfg(not(target_arch = "wasm32"))]
const EDT_Y_ZBATCH: usize = 16;

/// Dense 3D signed distance volume evaluated at voxel centers `origin + (i + 0.5) * voxel_size`.
#[derive(Debug, Clone)]
pub struct VoxelDistanceGrid {
    pub origin: [f32; 3],
    pub voxel_size: f32,
    pub dims: [usize; 3],
    pub values: Vec<f32>,
    pub min_val: f32,
    pub max_val: f32,
    /// Stable content hash so identical grids deduplicate in CSE.
    pub content_hash: u64,
}

impl PartialEq for VoxelDistanceGrid {
    fn eq(&self, other: &Self) -> bool {
        self.content_hash == other.content_hash
            && self.dims == other.dims
            && self.voxel_size.to_bits() == other.voxel_size.to_bits()
            && self.origin.map(f32::to_bits) == other.origin.map(f32::to_bits)
            && self.values.len() == other.values.len()
            && self
                .values
                .iter()
                .zip(&other.values)
                .all(|(a, b)| a.to_bits() == b.to_bits())
    }
}

impl Eq for VoxelDistanceGrid {}

impl Hash for VoxelDistanceGrid {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.content_hash.hash(state);
    }
}

impl VoxelDistanceGrid {
    /// Build an exact signed distance grid from a flat `solid[x + w * (z + d * y)]` mask.
    ///
    /// Negative values lie inside solid voxels; positive values lie in air.
    pub fn from_solid_mask(
        origin: [f32; 3],
        voxel_size: f32,
        dims: [usize; 3],
        solid: &[bool],
    ) -> Self {
        let [nx, ny, nz] = dims;
        let total = nx * ny * nz;
        assert_eq!(solid.len(), total);

        // Two-buffer EDT: reuse a single `work` buffer for both outside and inside
        // squared-distance transforms, writing the final signed distances directly
        // into `values` during the Y pass (cuts peak memory by 33%).
        let mut work = vec![0.0f32; total];
        let mut values = vec![0.0f32; total];

        // Pass 1: distance from solid voxels (for air cells: !solid[i])
        init_edt_mask(&mut work, solid, false);
        edt_xz_inplace(&mut work, nx, ny, nz);
        edt_y_into_signed(&work, solid, false, voxel_size, nx, ny, nz, &mut values);

        // Pass 2: distance from air voxels (for solid cells: solid[i])
        init_edt_mask(&mut work, solid, true);
        edt_xz_inplace(&mut work, nx, ny, nz);
        edt_y_into_signed(&work, solid, true, voxel_size, nx, ny, nz, &mut values);

        drop(work);
        Self::from_values(origin, voxel_size, dims, values)
    }

    pub fn from_values(
        origin: [f32; 3],
        voxel_size: f32,
        dims: [usize; 3],
        values: Vec<f32>,
    ) -> Self {
        let mut min_val = f32::INFINITY;
        let mut max_val = f32::NEG_INFINITY;
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &c in &origin {
            h ^= c.to_bits() as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= voxel_size.to_bits() as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        for &d in &dims {
            h ^= d as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        for &v in &values {
            min_val = min_val.min(v);
            max_val = max_val.max(v);
            h ^= v.to_bits() as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Self {
            origin,
            voxel_size,
            dims,
            values,
            min_val,
            max_val,
            content_hash: h,
        }
    }

    pub fn aabb(&self) -> Aabb {
        let max = [
            self.origin[0] + self.dims[0] as f32 * self.voxel_size,
            self.origin[1] + self.dims[1] as f32 * self.voxel_size,
            self.origin[2] + self.dims[2] as f32 * self.voxel_size,
        ];
        Aabb::new(self.origin, max).expect("valid voxel grid bounds")
    }

    #[inline]
    fn idx(&self, x: usize, y: usize, z: usize) -> usize {
        x + self.dims[0] * (z + self.dims[2] * y)
    }

    /// Smooth trilinear SDF evaluation, with exact exterior AABB distance outside the grid.
    #[inline]
    pub fn eval_f32(&self, x: f32, y: f32, z: f32) -> f32 {
        let [nx, ny, nz] = self.dims;
        let inv = 1.0 / self.voxel_size;
        let gx = (x - self.origin[0]) * inv - 0.5;
        let gy = (y - self.origin[1]) * inv - 0.5;
        let gz = (z - self.origin[2]) * inv - 0.5;

        let max_x = (nx - 1) as f32;
        let max_y = (ny - 1) as f32;
        let max_z = (nz - 1) as f32;

        let cx = gx.clamp(0.0, max_x);
        let cy = gy.clamp(0.0, max_y);
        let cz = gz.clamp(0.0, max_z);

        let dx_out = (gx - cx) * self.voxel_size;
        let dy_out = (gy - cy) * self.voxel_size;
        let dz_out = (gz - cz) * self.voxel_size;
        let out_dist = (dx_out * dx_out + dy_out * dy_out + dz_out * dz_out).sqrt();

        let x0 = (cx.floor() as usize).min(nx - 1);
        let y0 = (cy.floor() as usize).min(ny - 1);
        let z0 = (cz.floor() as usize).min(nz - 1);
        let x1 = (x0 + 1).min(nx - 1);
        let y1 = (y0 + 1).min(ny - 1);
        let z1 = (z0 + 1).min(nz - 1);

        let tx = cx - x0 as f32;
        let ty = cy - y0 as f32;
        let tz = cz - z0 as f32;

        let c000 = self.values[self.idx(x0, y0, z0)];
        let c100 = self.values[self.idx(x1, y0, z0)];
        let c010 = self.values[self.idx(x0, y1, z0)];
        let c110 = self.values[self.idx(x1, y1, z0)];
        let c001 = self.values[self.idx(x0, y0, z1)];
        let c101 = self.values[self.idx(x1, y0, z1)];
        let c011 = self.values[self.idx(x0, y1, z1)];
        let c111 = self.values[self.idx(x1, y1, z1)];

        let c00 = c000 + (c100 - c000) * tx;
        let c10 = c010 + (c110 - c010) * tx;
        let c01 = c001 + (c101 - c001) * tx;
        let c11 = c011 + (c111 - c011) * tx;
        let c0 = c00 + (c10 - c00) * ty;
        let c1 = c01 + (c11 - c01) * ty;
        let sample = c0 + (c1 - c0) * tz;

        if out_dist > 0.0 {
            sample.max(0.0) + out_dist
        } else {
            sample
        }
    }

    /// Analytic trilinear gradient via forward-mode `Dual3`.
    #[inline]
    pub fn eval_dual(&self, p: [Dual3; 3]) -> Dual3 {
        let [nx, ny, nz] = self.dims;
        let inv = 1.0 / self.voxel_size;
        let gx = (p[0].v - self.origin[0]) * inv - 0.5;
        let gy = (p[1].v - self.origin[1]) * inv - 0.5;
        let gz = (p[2].v - self.origin[2]) * inv - 0.5;

        let max_x = (nx - 1) as f32;
        let max_y = (ny - 1) as f32;
        let max_z = (nz - 1) as f32;

        let cx = gx.clamp(0.0, max_x);
        let cy = gy.clamp(0.0, max_y);
        let cz = gz.clamp(0.0, max_z);

        let x0 = (cx.floor() as usize).min(nx - 1);
        let y0 = (cy.floor() as usize).min(ny - 1);
        let z0 = (cz.floor() as usize).min(nz - 1);
        let x1 = (x0 + 1).min(nx - 1);
        let y1 = (y0 + 1).min(ny - 1);
        let z1 = (z0 + 1).min(nz - 1);

        let tx = cx - x0 as f32;
        let ty = cy - y0 as f32;
        let tz = cz - z0 as f32;

        let c000 = self.values[self.idx(x0, y0, z0)];
        let c100 = self.values[self.idx(x1, y0, z0)];
        let c010 = self.values[self.idx(x0, y1, z0)];
        let c110 = self.values[self.idx(x1, y1, z0)];
        let c001 = self.values[self.idx(x0, y0, z1)];
        let c101 = self.values[self.idx(x1, y0, z1)];
        let c011 = self.values[self.idx(x0, y1, z1)];
        let c111 = self.values[self.idx(x1, y1, z1)];

        let c00 = c000 + (c100 - c000) * tx;
        let c10 = c010 + (c110 - c010) * tx;
        let c01 = c001 + (c101 - c001) * tx;
        let c11 = c011 + (c111 - c011) * tx;
        let c0 = c00 + (c10 - c00) * ty;
        let c1 = c01 + (c11 - c01) * ty;
        let val = c0 + (c1 - c0) * tz;

        let dfdx = (((c100 - c000) * (1.0 - ty) + (c110 - c010) * ty) * (1.0 - tz)
            + ((c101 - c001) * (1.0 - ty) + (c111 - c011) * ty) * tz)
            * inv;
        let dfdy = ((c10 - c00) * (1.0 - tz) + (c11 - c01) * tz) * inv;
        let dfdz = (c1 - c0) * inv;

        let dx_out = (gx - cx) * self.voxel_size;
        let dy_out = (gy - cy) * self.voxel_size;
        let dz_out = (gz - cz) * self.voxel_size;
        let out_dist = (dx_out * dx_out + dy_out * dy_out + dz_out * dz_out).sqrt();

        let (v, g) = if out_dist > 1e-6 {
            (
                val.max(0.0) + out_dist,
                [dx_out / out_dist, dy_out / out_dist, dz_out / out_dist],
            )
        } else {
            (val, [dfdx, dfdy, dfdz])
        };

        Dual3 {
            v,
            d: [
                g[0] * p[0].d[0] + g[1] * p[1].d[0] + g[2] * p[2].d[0],
                g[0] * p[0].d[1] + g[1] * p[1].d[1] + g[2] * p[2].d[1],
                g[0] * p[0].d[2] + g[1] * p[1].d[2] + g[2] * p[2].d[2],
            ],
        }
    }

    /// Conservative interval bound over an arbitrary 3D box (enables O(1) `8×8×8` brick pruning!).
    #[inline]
    pub fn eval_interval(&self, b: Interval3) -> Interval {
        let aabb = self.aabb();
        // Closest point distance from box b to the grid AABB
        let dx = if b.x.hi < aabb.min[0] {
            aabb.min[0] - b.x.hi
        } else if b.x.lo > aabb.max[0] {
            b.x.lo - aabb.max[0]
        } else {
            0.0
        };
        let dy = if b.y.hi < aabb.min[1] {
            aabb.min[1] - b.y.hi
        } else if b.y.lo > aabb.max[1] {
            b.y.lo - aabb.max[1]
        } else {
            0.0
        };
        let dz = if b.z.hi < aabb.min[2] {
            aabb.min[2] - b.z.hi
        } else if b.z.lo > aabb.max[2] {
            b.z.lo - aabb.max[2]
        } else {
            0.0
        };
        let min_out = (dx * dx + dy * dy + dz * dz).sqrt();
        if min_out > 0.0 {
            return Interval::new(min_out, f32::INFINITY);
        }

        // Box overlaps the grid: scan overlapped grid cells (tiny for an 8x8x8 brick!)
        let [nx, ny, nz] = self.dims;
        let inv = 1.0 / self.voxel_size;
        let ix0 = (((b.x.lo - self.origin[0]) * inv - 0.5).floor() as isize).clamp(0, nx as isize - 1) as usize;
        let ix1 = (((b.x.hi - self.origin[0]) * inv - 0.5).ceil() as isize).clamp(0, nx as isize - 1) as usize;
        let iy0 = (((b.y.lo - self.origin[1]) * inv - 0.5).floor() as isize).clamp(0, ny as isize - 1) as usize;
        let iy1 = (((b.y.hi - self.origin[1]) * inv - 0.5).ceil() as isize).clamp(0, ny as isize - 1) as usize;
        let iz0 = (((b.z.lo - self.origin[2]) * inv - 0.5).floor() as isize).clamp(0, nz as isize - 1) as usize;
        let iz1 = (((b.z.hi - self.origin[2]) * inv - 0.5).ceil() as isize).clamp(0, nz as isize - 1) as usize;

        let cells = (ix1 - ix0 + 1) * (iy1 - iy0 + 1) * (iz1 - iz0 + 1);
        if cells > 4096 {
            return Interval::new(self.min_val, f32::INFINITY);
        }
        let inner_min_x = self.origin[0] + 0.5 * self.voxel_size;
        let inner_min_y = self.origin[1] + 0.5 * self.voxel_size;
        let inner_min_z = self.origin[2] + 0.5 * self.voxel_size;
        let inner_max_x = self.origin[0] + (nx as f32 - 0.5) * self.voxel_size;
        let inner_max_y = self.origin[1] + (ny as f32 - 0.5) * self.voxel_size;
        let inner_max_z = self.origin[2] + (nz as f32 - 0.5) * self.voxel_size;
        let strictly_inside_centers = b.x.is_finite()
            && b.y.is_finite()
            && b.z.is_finite()
            && b.x.lo >= inner_min_x
            && b.x.hi <= inner_max_x
            && b.y.lo >= inner_min_y
            && b.y.hi <= inner_max_y
            && b.z.lo >= inner_min_z
            && b.z.hi <= inner_max_z;

        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for y in iy0..=iy1 {
            for z in iz0..=iz1 {
                let row = self.dims[0] * (z + self.dims[2] * y);
                for x in ix0..=ix1 {
                    let v = self.values[row + x];
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
        }
        if strictly_inside_centers {
            Interval::new(lo, hi).expand(1e-5)
        } else {
            Interval::new(lo, f32::INFINITY)
        }
    }
}

/// 1D squared Euclidean distance transform (Felzenszwalb & Huttenlocher, 2012).
fn edt_1d(f: &[f32], d: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    if n == 0 {
        return;
    }
    // Fast skip for all-zero or all-infinity lines (common in exterior/interior
    // slices of bounded schematics).
    let first = f[0];
    if (first == 0.0 || first >= EDT_INF) && f[1..].iter().all(|&x| x == first) {
        d.fill(first);
        return;
    }

    let mut k = 0usize;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;

    for q in 1..n {
        let fq = f[q];
        let qf = q as f32;
        let fq_plus_q2 = fq + qf * qf;
        loop {
            let vk = v[k];
            let vkf = vk as f32;
            let s = (fq_plus_q2 - (f[vk] + vkf * vkf)) / (2.0 * (qf - vkf));
            if s <= z[k] {
                if k == 0 {
                    v[0] = q;
                    z[1] = f32::INFINITY;
                    break;
                }
                k -= 1;
            } else {
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = f32::INFINITY;
                break;
            }
        }
    }

    let mut k = 0usize;
    for (q, out) in d[..n].iter_mut().enumerate() {
        let qf = q as f32;
        while z[k + 1] < qf {
            k += 1;
        }
        let vk = v[k];
        let diff = qf - vk as f32;
        *out = diff * diff + f[vk];
    }
}

fn init_edt_mask(work: &mut [f32], solid: &[bool], target_solid: bool) {
    let assign = |w: &mut [f32], s: &[bool]| {
        if target_solid {
            for (dst, &is_solid) in w.iter_mut().zip(s.iter()) {
                *dst = if is_solid { EDT_INF } else { 0.0 };
            }
        } else {
            for (dst, &is_solid) in w.iter_mut().zip(s.iter()) {
                *dst = if is_solid { 0.0 } else { EDT_INF };
            }
        }
    };

    #[cfg(not(target_arch = "wasm32"))]
    if work.len() >= EDT_PARALLEL_THRESHOLD {
        work.par_chunks_mut(16_384)
            .zip(solid.par_chunks(16_384))
            .for_each(|(w, s)| assign(w, s));
        return;
    }
    assign(work, solid);
}

struct Edt1dScratch {
    f: Vec<f32>,
    d: Vec<f32>,
    v: Vec<usize>,
    z: Vec<f32>,
    tile_in: Vec<f32>,
    tile_out: Vec<f32>,
}

impl Edt1dScratch {
    fn new(max_n: usize) -> Self {
        Self {
            f: vec![0.0; max_n],
            d: vec![0.0; max_n],
            v: vec![0; max_n],
            z: vec![0.0; max_n + 1],
            tile_in: vec![0.0; EDT_TILE_X * max_n],
            tile_out: vec![0.0; EDT_TILE_X * max_n],
        }
    }
}

fn edt_xz_layer(layer: &mut [f32], nx: usize, nz: usize, sc: &mut Edt1dScratch) {
    // X pass (contiguous rows)
    for z_i in 0..nz {
        let base = z_i * nx;
        let row = &mut layer[base..base + nx];
        sc.f[..nx].copy_from_slice(row);
        edt_1d(&sc.f[..nx], &mut sc.d[..nx], &mut sc.v[..nx], &mut sc.z[..=nx]);
        row.copy_from_slice(&sc.d[..nx]);
    }

    // Z pass with 16-wide X cache tiling so every load/store hits contiguous cache lines
    let mut x0 = 0usize;
    while x0 < nx {
        let w = (nx - x0).min(EDT_TILE_X);
        for z_i in 0..nz {
            let src = &layer[z_i * nx + x0..z_i * nx + x0 + w];
            for dx in 0..w {
                sc.tile_in[dx * nz + z_i] = src[dx];
            }
        }
        for dx in 0..w {
            let f_col = &sc.tile_in[dx * nz..(dx + 1) * nz];
            let d_col = &mut sc.tile_out[dx * nz..(dx + 1) * nz];
            edt_1d(f_col, d_col, &mut sc.v[..nz], &mut sc.z[..=nz]);
        }
        for z_i in 0..nz {
            let dst = &mut layer[z_i * nx + x0..z_i * nx + x0 + w];
            for dx in 0..w {
                dst[dx] = sc.tile_out[dx * nz + z_i];
            }
        }
        x0 += w;
    }
}

fn edt_xz_inplace(grid: &mut [f32], nx: usize, ny: usize, nz: usize) {
    let _ = ny;
    let layer_len = nx * nz;
    let max_xz = nx.max(nz);
    #[cfg(not(target_arch = "wasm32"))]
    if nx * ny * nz >= EDT_PARALLEL_THRESHOLD && ny >= 4 {
        grid.par_chunks_mut(layer_len)
            .for_each_init(|| Edt1dScratch::new(max_xz), |sc, layer| {
                edt_xz_layer(layer, nx, nz, sc);
            });
        return;
    }

    let mut sc = Edt1dScratch::new(max_xz);
    for layer in grid.chunks_exact_mut(layer_len) {
        edt_xz_layer(layer, nx, nz, &mut sc);
    }
}

/// Run the Y-pass EDT reading immutable `work`, and write final signed distances
/// into `values` for all voxels matching `target_solid`.
#[allow(clippy::too_many_arguments)]
fn edt_y_into_signed(
    work: &[f32],
    solid: &[bool],
    target_solid: bool,
    voxel_size: f32,
    nx: usize,
    ny: usize,
    nz: usize,
    values: &mut [f32],
) {
    let layer_len = nx * nz;

    #[cfg(not(target_arch = "wasm32"))]
    if nx * ny * nz >= EDT_PARALLEL_THRESHOLD && nz >= 4 {
        let mut z0 = 0usize;
        while z0 < nz {
            let z_end = (z0 + EDT_Y_ZBATCH).min(nz);
            let slabs: Vec<Vec<f32>> = (z0..z_end)
                .into_par_iter()
                .map_init(
                    || Edt1dScratch::new(ny),
                    |sc, z_i| {
                        let mut slab = vec![0.0f32; ny * nx];
                        let mut x0 = 0usize;
                        while x0 < nx {
                            let w = (nx - x0).min(EDT_TILE_X);
                            for y in 0..ny {
                                let base = y * layer_len + z_i * nx + x0;
                                let src = &work[base..base + w];
                                for dx in 0..w {
                                    sc.tile_in[dx * ny + y] = src[dx];
                                }
                            }
                            for dx in 0..w {
                                let f_col = &sc.tile_in[dx * ny..(dx + 1) * ny];
                                let d_col = &mut sc.tile_out[dx * ny..(dx + 1) * ny];
                                edt_1d(f_col, d_col, &mut sc.v[..ny], &mut sc.z[..=ny]);
                            }
                            for y in 0..ny {
                                let dst = &mut slab[y * nx + x0..y * nx + x0 + w];
                                for dx in 0..w {
                                    dst[dx] = sc.tile_out[dx * ny + y];
                                }
                            }
                            x0 += w;
                        }
                        slab
                    },
                )
                .collect();

            // Write each Y-layer's batch rows into `values` in parallel!
            values
                .par_chunks_mut(layer_len)
                .zip(solid.par_chunks(layer_len))
                .enumerate()
                .for_each(|(y, (val_layer, solid_layer))| {
                    let slab_row_off = y * nx;
                    for (local_z, slab) in slabs.iter().enumerate() {
                        let z_i = z0 + local_z;
                        let dst = &mut val_layer[z_i * nx..(z_i + 1) * nx];
                        let s_row = &solid_layer[z_i * nx..(z_i + 1) * nx];
                        let sq_row = &slab[slab_row_off..slab_row_off + nx];
                        if target_solid {
                            for i in 0..nx {
                                if s_row[i] {
                                    dst[i] = -(sq_row[i].sqrt() - 0.5).max(0.05) * voxel_size;
                                }
                            }
                        } else {
                            for i in 0..nx {
                                if !s_row[i] {
                                    dst[i] = (sq_row[i].sqrt() - 0.5).max(0.05) * voxel_size;
                                }
                            }
                        }
                    }
                });

            z0 = z_end;
        }
        return;
    }

    // Single-threaded / WASM cache-tiled Y pass (only 16 * ny * 8 bytes of scratch!)
    let mut sc = Edt1dScratch::new(ny);
    for z_i in 0..nz {
        let mut x0 = 0usize;
        while x0 < nx {
            let w = (nx - x0).min(EDT_TILE_X);
            for y in 0..ny {
                let base = y * layer_len + z_i * nx + x0;
                let src = &work[base..base + w];
                for dx in 0..w {
                    sc.tile_in[dx * ny + y] = src[dx];
                }
            }
            for dx in 0..w {
                let f_col = &sc.tile_in[dx * ny..(dx + 1) * ny];
                let d_col = &mut sc.tile_out[dx * ny..(dx + 1) * ny];
                edt_1d(f_col, d_col, &mut sc.v[..ny], &mut sc.z[..=ny]);
            }
            for y in 0..ny {
                let base = y * layer_len + z_i * nx + x0;
                let dst = &mut values[base..base + w];
                let s_row = &solid[base..base + w];
                if target_solid {
                    for dx in 0..w {
                        if s_row[dx] {
                            dst[dx] =
                                -(sc.tile_out[dx * ny + y].sqrt() - 0.5).max(0.05) * voxel_size;
                        }
                    }
                } else {
                    for dx in 0..w {
                        if !s_row[dx] {
                            dst[dx] =
                                (sc.tile_out[dx * ny + y].sqrt() - 0.5).max(0.05) * voxel_size;
                        }
                    }
                }
            }
            x0 += w;
        }
    }
}
