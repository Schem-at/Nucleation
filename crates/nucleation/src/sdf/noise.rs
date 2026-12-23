//! Deterministic seeded procedural noise: value noise, Perlin gradient noise,
//! fractal Brownian motion (standard & ridged), and Worley/cellular fields.
//!
//! All lattice hashing uses pure 32-bit integer arithmetic so identical
//! `(coordinates, seed)` always produce bit-identical results across native
//! platforms, WASM, and every language binding.

use serde::{Deserialize, Serialize};

/// Safe coordinate headroom below `i32::MAX` for lattice hashing.
pub(crate) const MAX_SAFE_LATTICE_COORD: f64 = i32::MAX as f64 - 1024.0;

/// What a Worley / cellular noise node outputs per point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum CellMode {
    /// Distance to the nearest feature point (rounded blobs).
    F1,
    /// Distance to the second-nearest feature point.
    F2,
    /// `F2 - F1`: zero on cell walls, classic Voronoi crack field.
    #[default]
    F2MinusF1,
    /// Deterministic per-cell constant in `[0, 1)`: Voronoi mosaic.
    Value,
}

/// Pure integer 3D lattice hash returning a `u32`.
#[inline]
pub fn hash_u32_3(x: i32, y: i32, z: i32, seed: i32) -> u32 {
    let mut h = (x as u32)
        .wrapping_mul(374_761_393)
        .wrapping_add((y as u32).wrapping_mul(1_103_515_245))
        .wrapping_add((z as u32).wrapping_mul(668_265_263))
        .wrapping_add((seed as u32).wrapping_mul(1_442_695_041));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^ (h >> 16)
}

/// Integer hash over a 3D lattice point + seed in `[0, 1)`.
#[inline]
pub fn hash01_3(x: i32, y: i32, z: i32, seed: i32) -> f32 {
    (hash_u32_3(x, y, z, seed) & 0x7FFF_FFFF) as f32 / 0x8000_0000u32 as f32
}

/// 2D lattice hash in `[0, 1)`.
#[inline]
pub fn hash01_2(x: i32, z: i32, seed: i32) -> f32 {
    hash01_3(x, 0, z, seed)
}

#[inline]
fn smoothstep(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn quintic(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn floor_i(v: f32) -> i32 {
    v.floor() as i32
}

#[inline]
fn coords_safe(coords: &[f32]) -> bool {
    coords
        .iter()
        .all(|&c| c.is_finite() && (c as f64).abs() < MAX_SAFE_LATTICE_COORD)
}

/// Trilinearly-interpolated value noise in `[0, 1)`.
pub fn value_noise3(x: f32, y: f32, z: f32, seed: i32) -> f32 {
    if !coords_safe(&[x, y, z]) {
        return 0.5;
    }
    let (x0, y0, z0) = (floor_i(x), floor_i(y), floor_i(z));
    let (fx, fy, fz) = (x - x0 as f32, y - y0 as f32, z - z0 as f32);
    let (u, v, w) = (smoothstep(fx), smoothstep(fy), smoothstep(fz));

    let c000 = hash01_3(x0, y0, z0, seed);
    let c100 = hash01_3(x0.wrapping_add(1), y0, z0, seed);
    let c010 = hash01_3(x0, y0.wrapping_add(1), z0, seed);
    let c110 = hash01_3(x0.wrapping_add(1), y0.wrapping_add(1), z0, seed);
    let c001 = hash01_3(x0, y0, z0.wrapping_add(1), seed);
    let c101 = hash01_3(x0.wrapping_add(1), y0, z0.wrapping_add(1), seed);
    let c011 = hash01_3(x0, y0.wrapping_add(1), z0.wrapping_add(1), seed);
    let c111 = hash01_3(
        x0.wrapping_add(1),
        y0.wrapping_add(1),
        z0.wrapping_add(1),
        seed,
    );

    let x00 = c000 + (c100 - c000) * u;
    let x10 = c010 + (c110 - c010) * u;
    let x01 = c001 + (c101 - c001) * u;
    let x11 = c011 + (c111 - c011) * u;
    let y0v = x00 + (x10 - x00) * v;
    let y1v = x01 + (x11 - x01) * v;
    y0v + (y1v - y0v) * w
}

/// Bilinearly-interpolated 2D value noise in `[0, 1)`.
pub fn value_noise2(x: f32, z: f32, seed: i32) -> f32 {
    if !coords_safe(&[x, z]) {
        return 0.5;
    }
    let (x0, z0) = (floor_i(x), floor_i(z));
    let (fx, fz) = (x - x0 as f32, z - z0 as f32);
    let (u, v) = (smoothstep(fx), smoothstep(fz));

    let a = hash01_2(x0, z0, seed);
    let b = hash01_2(x0.wrapping_add(1), z0, seed);
    let c = hash01_2(x0, z0.wrapping_add(1), seed);
    let d = hash01_2(x0.wrapping_add(1), z0.wrapping_add(1), seed);

    (a + (b - a) * u) * (1.0 - v) + (c + (d - c) * u) * v
}

/// 2D Perlin gradient dot product using 8 unit-ish directions.
#[inline]
fn grad2(hash: u32, dx: f32, dz: f32) -> f32 {
    // 8 gradients spaced by 45 degrees (normalized so max dot over unit square <= 1)
    const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match hash & 7 {
        0 => dx,
        1 => -dx,
        2 => dz,
        3 => -dz,
        4 => (dx + dz) * INV_SQRT2,
        5 => (-dx + dz) * INV_SQRT2,
        6 => (dx - dz) * INV_SQRT2,
        _ => (-dx - dz) * INV_SQRT2,
    }
}

/// 2D Perlin gradient noise in `[-1, 1]`.
pub fn perlin2(x: f32, z: f32, seed: i32) -> f32 {
    if !coords_safe(&[x, z]) {
        return 0.0;
    }
    let (x0, z0) = (floor_i(x), floor_i(z));
    let (fx, fz) = (x - x0 as f32, z - z0 as f32);
    let (u, v) = (quintic(fx), quintic(fz));

    let g00 = grad2(hash_u32_3(x0, 0, z0, seed), fx, fz);
    let g10 = grad2(hash_u32_3(x0.wrapping_add(1), 0, z0, seed), fx - 1.0, fz);
    let g01 = grad2(hash_u32_3(x0, 0, z0.wrapping_add(1), seed), fx, fz - 1.0);
    let g11 = grad2(
        hash_u32_3(x0.wrapping_add(1), 0, z0.wrapping_add(1), seed),
        fx - 1.0,
        fz - 1.0,
    );

    let nx0 = g00 + (g10 - g00) * u;
    let nx1 = g01 + (g11 - g01) * u;
    // Theoretical max of 2D unit-gradient Perlin is ~0.707; scale by sqrt(2) and clamp to [-1, 1].
    ((nx0 + (nx1 - nx0) * v) * std::f32::consts::SQRT_2).clamp(-1.0, 1.0)
}

/// 3D Perlin gradient dot product (Ken Perlin's 12 cube-edge directions).
#[inline]
fn grad3(hash: u32, dx: f32, dy: f32, dz: f32) -> f32 {
    match hash & 15 {
        0 => dx + dy,
        1 => -dx + dy,
        2 => dx - dy,
        3 => -dx - dy,
        4 => dx + dz,
        5 => -dx + dz,
        6 => dx - dz,
        7 => -dx - dz,
        8 => dy + dz,
        9 => -dy + dz,
        10 => dy - dz,
        11 => -dy - dz,
        12 => dx + dy,
        13 => -dy + dz,
        14 => -dx + dy,
        _ => -dy - dz,
    }
}

/// 3D Perlin gradient noise in `[-1, 1]`.
pub fn perlin3(x: f32, y: f32, z: f32, seed: i32) -> f32 {
    if !coords_safe(&[x, y, z]) {
        return 0.0;
    }
    let (x0, y0, z0) = (floor_i(x), floor_i(y), floor_i(z));
    let (fx, fy, fz) = (x - x0 as f32, y - y0 as f32, z - z0 as f32);
    let (u, v, w) = (quintic(fx), quintic(fy), quintic(fz));

    let x1 = x0.wrapping_add(1);
    let y1 = y0.wrapping_add(1);
    let z1 = z0.wrapping_add(1);

    let c000 = grad3(hash_u32_3(x0, y0, z0, seed), fx, fy, fz);
    let c100 = grad3(hash_u32_3(x1, y0, z0, seed), fx - 1.0, fy, fz);
    let c010 = grad3(hash_u32_3(x0, y1, z0, seed), fx, fy - 1.0, fz);
    let c110 = grad3(hash_u32_3(x1, y1, z0, seed), fx - 1.0, fy - 1.0, fz);
    let c001 = grad3(hash_u32_3(x0, y0, z1, seed), fx, fy, fz - 1.0);
    let c101 = grad3(hash_u32_3(x1, y0, z1, seed), fx - 1.0, fy, fz - 1.0);
    let c011 = grad3(hash_u32_3(x0, y1, z1, seed), fx, fy - 1.0, fz - 1.0);
    let c111 = grad3(hash_u32_3(x1, y1, z1, seed), fx - 1.0, fy - 1.0, fz - 1.0);

    let x00 = c000 + (c100 - c000) * u;
    let x10 = c010 + (c110 - c010) * u;
    let x01 = c001 + (c101 - c001) * u;
    let x11 = c011 + (c111 - c011) * u;
    let y0v = x00 + (x10 - x00) * v;
    let y1v = x01 + (x11 - x01) * v;
    (y0v + (y1v - y0v) * w).clamp(-1.0, 1.0)
}

/// 3D fractal Brownian motion (value noise) in `[-1, 1]`.
pub fn fbm3(x: f32, y: f32, z: f32, seed: i32, frequency: f32, octaves: u32) -> f32 {
    fbm3_params(x, y, z, seed, frequency, octaves, 2.0, 0.5, false, false)
}

/// 2D fractal Brownian motion (value noise) in `[-1, 1]`.
pub fn fbm2(x: f32, z: f32, seed: i32, frequency: f32, octaves: u32) -> f32 {
    fbm2_params(x, z, seed, frequency, octaves, 2.0, 0.5, false, false)
}

/// Configurable 3D FBM (Perlin or Value, standard or ridged).
/// Standard returns `[-1, 1]`; ridged returns `[0, 1]`.
#[allow(clippy::too_many_arguments)]
pub fn fbm3_params(
    x: f32,
    y: f32,
    z: f32,
    seed: i32,
    frequency: f32,
    octaves: u32,
    lacunarity: f32,
    gain: f32,
    use_perlin: bool,
    ridged: bool,
) -> f32 {
    let octaves = octaves.clamp(1, 8);
    let mut amp = 1.0f32;
    let mut freq = frequency;
    let mut sum = 0.0f32;
    let mut norm = 0.0f32;
    for o in 0..octaves {
        let s = seed.wrapping_add(o as i32 * 101);
        let sx = x * freq;
        let sy = y * freq;
        let sz = z * freq;
        if !coords_safe(&[sx, sy, sz]) {
            break;
        }
        let sample = if use_perlin {
            perlin3(sx, sy, sz, s)
        } else {
            value_noise3(sx, sy, sz, s) * 2.0 - 1.0
        };
        let contribution = if ridged {
            let r = 1.0 - sample.abs();
            r * r
        } else {
            sample
        };
        sum += amp * contribution;
        norm += amp;
        amp *= gain;
        freq *= lacunarity;
    }
    if norm <= 0.0 {
        0.0
    } else if ridged {
        (sum / norm).clamp(0.0, 1.0)
    } else {
        (sum / norm).clamp(-1.0, 1.0)
    }
}

/// Configurable 2D FBM (Perlin or Value, standard or ridged).
/// Standard returns `[-1, 1]`; ridged returns `[0, 1]`.
#[allow(clippy::too_many_arguments)]
pub fn fbm2_params(
    x: f32,
    z: f32,
    seed: i32,
    frequency: f32,
    octaves: u32,
    lacunarity: f32,
    gain: f32,
    use_perlin: bool,
    ridged: bool,
) -> f32 {
    let octaves = octaves.clamp(1, 8);
    let mut amp = 1.0f32;
    let mut freq = frequency;
    let mut sum = 0.0f32;
    let mut norm = 0.0f32;
    for o in 0..octaves {
        let s = seed.wrapping_add(o as i32 * 101);
        let sx = x * freq;
        let sz = z * freq;
        if !coords_safe(&[sx, sz]) {
            break;
        }
        let sample = if use_perlin {
            perlin2(sx, sz, s)
        } else {
            value_noise2(sx, sz, s) * 2.0 - 1.0
        };
        let contribution = if ridged {
            let r = 1.0 - sample.abs();
            r * r
        } else {
            sample
        };
        sum += amp * contribution;
        norm += amp;
        amp *= gain;
        freq *= lacunarity;
    }
    if norm <= 0.0 {
        0.0
    } else if ridged {
        (sum / norm).clamp(0.0, 1.0)
    } else {
        (sum / norm).clamp(-1.0, 1.0)
    }
}

/// 3D Worley / cellular noise.
///
/// Output range:
/// - `F1`: `[0, sqrt(3) * (1 + jitter/2)]` (approx `[0, 2.6]` for `jitter = 1`)
/// - `F2`: `[0, sqrt(3) * 2]`
/// - `F2MinusF1`: `[0, sqrt(3) * 2]`
/// - `Value`: `[0, 1]`
pub fn worley3(
    x: f32,
    y: f32,
    z: f32,
    frequency: f32,
    seed: i32,
    jitter: f32,
    mode: CellMode,
) -> f32 {
    let sx = x * frequency;
    let sy = y * frequency;
    let sz = z * frequency;
    if !coords_safe(&[sx, sy, sz]) {
        return 0.0;
    }
    let ix = sx.floor() as i32;
    let iy = sy.floor() as i32;
    let iz = sz.floor() as i32;
    let fx = sx - ix as f32;
    let fy = sy - iy as f32;
    let fz = sz - iz as f32;

    let mut f1 = f32::INFINITY;
    let mut f2 = f32::INFINITY;
    let mut best_cell = (ix, iy, iz);
    let j = jitter.clamp(0.0, 1.0);
    let center_bias = 0.5 * (1.0 - j);

    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let cx = ix.wrapping_add(dx);
                let cy = iy.wrapping_add(dy);
                let cz = iz.wrapping_add(dz);
                let px = dx as f32 + center_bias + hash01_3(cx, cy, cz, seed) * j;
                let py =
                    dy as f32 + center_bias + hash01_3(cx, cy, cz, seed.wrapping_add(17)) * j;
                let pz =
                    dz as f32 + center_bias + hash01_3(cx, cy, cz, seed.wrapping_add(31)) * j;
                let ddx = px - fx;
                let ddy = py - fy;
                let ddz = pz - fz;
                let d2 = ddx * ddx + ddy * ddy + ddz * ddz;
                if d2 < f1 {
                    f2 = f1;
                    f1 = d2;
                    best_cell = (cx, cy, cz);
                } else if d2 < f2 {
                    f2 = d2;
                }
            }
        }
    }

    match mode {
        CellMode::F1 => f1.sqrt(),
        CellMode::F2 => f2.sqrt(),
        CellMode::F2MinusF1 => f2.sqrt() - f1.sqrt(),
        CellMode::Value => hash01_3(
            best_cell.0,
            best_cell.1,
            best_cell.2,
            seed.wrapping_add(73),
        ),
    }
}

// ── 8-Lane Batched Noise (Bit-for-Bit Identical to Scalar) ───────────────────

#[inline]
fn hash_u32_3_with_yz(x: i32, hyz: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(374_761_393).wrapping_add(hyz);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^ (h >> 16)
}

#[inline]
fn hash01_3_with_yz(x: i32, hyz: u32) -> f32 {
    (hash_u32_3_with_yz(x, hyz) & 0x7FFF_FFFF) as f32 / 0x8000_0000u32 as f32
}

/// Evaluate 3D Perlin noise across `len` (1..=8) lanes, bit-for-bit identical
/// to calling [`perlin3`] per lane. Hoists Y/Z lattice work and caches X-cell
/// corner hashes when consecutive lanes share `(y, z)` and X lattice cell.
#[inline]
pub fn perlin3_x8(
    xs: &[f32; 8],
    ys: &[f32; 8],
    zs: &[f32; 8],
    len: usize,
    seed: i32,
    same_yz: bool,
    out: &mut [f32; 8],
) {
    if !same_yz {
        for i in 0..len {
            out[i] = perlin3(xs[i], ys[i], zs[i], seed);
        }
        return;
    }

    let y = ys[0];
    let z = zs[0];
    if !coords_safe(&[y, z]) {
        for i in 0..len {
            out[i] = 0.0;
        }
        return;
    }

    let y0 = floor_i(y);
    let z0 = floor_i(z);
    let fy = y - y0 as f32;
    let fz = z - z0 as f32;
    let v = quintic(fy);
    let w = quintic(fz);
    let y1 = y0.wrapping_add(1);
    let z1 = z0.wrapping_add(1);

    let hs = (seed as u32).wrapping_mul(1_442_695_041);
    let hy0 = (y0 as u32).wrapping_mul(1_103_515_245);
    let hy1 = (y1 as u32).wrapping_mul(1_103_515_245);
    let hz0 = (z0 as u32).wrapping_mul(668_265_263).wrapping_add(hs);
    let hz1 = (z1 as u32).wrapping_mul(668_265_263).wrapping_add(hs);

    let h00 = hy0.wrapping_add(hz0);
    let h10 = hy1.wrapping_add(hz0);
    let h01 = hy0.wrapping_add(hz1);
    let h11 = hy1.wrapping_add(hz1);

    let mut cached_x0 = i32::MIN;
    let mut has_cache = false;
    let mut g000 = 0u32;
    let mut g100 = 0u32;
    let mut g010 = 0u32;
    let mut g110 = 0u32;
    let mut g001 = 0u32;
    let mut g101 = 0u32;
    let mut g011 = 0u32;
    let mut g111 = 0u32;

    for i in 0..len {
        let x = xs[i];
        if !x.is_finite() || (x as f64).abs() >= MAX_SAFE_LATTICE_COORD {
            out[i] = 0.0;
            continue;
        }
        let x0 = floor_i(x);
        if !has_cache || x0 != cached_x0 {
            let x1 = x0.wrapping_add(1);
            if has_cache && x0 == cached_x0.wrapping_add(1) {
                // Shift right-face hashes to left-face: only 4 new hashes instead of 8!
                g000 = g100;
                g010 = g110;
                g001 = g101;
                g011 = g111;
                g100 = hash_u32_3_with_yz(x1, h00);
                g110 = hash_u32_3_with_yz(x1, h10);
                g101 = hash_u32_3_with_yz(x1, h01);
                g111 = hash_u32_3_with_yz(x1, h11);
            } else {
                g000 = hash_u32_3_with_yz(x0, h00);
                g100 = hash_u32_3_with_yz(x1, h00);
                g010 = hash_u32_3_with_yz(x0, h10);
                g110 = hash_u32_3_with_yz(x1, h10);
                g001 = hash_u32_3_with_yz(x0, h01);
                g101 = hash_u32_3_with_yz(x1, h01);
                g011 = hash_u32_3_with_yz(x0, h11);
                g111 = hash_u32_3_with_yz(x1, h11);
            }
            cached_x0 = x0;
            has_cache = true;
        }
        let fx = x - x0 as f32;
        let u = quintic(fx);
        let fx1 = fx - 1.0;
        let fy1 = fy - 1.0;
        let fz1 = fz - 1.0;

        let c000 = grad3(g000, fx, fy, fz);
        let c100 = grad3(g100, fx1, fy, fz);
        let c010 = grad3(g010, fx, fy1, fz);
        let c110 = grad3(g110, fx1, fy1, fz);
        let c001 = grad3(g001, fx, fy, fz1);
        let c101 = grad3(g101, fx1, fy, fz1);
        let c011 = grad3(g011, fx, fy1, fz1);
        let c111 = grad3(g111, fx1, fy1, fz1);

        let x00 = c000 + (c100 - c000) * u;
        let x10 = c010 + (c110 - c010) * u;
        let x01 = c001 + (c101 - c001) * u;
        let x11 = c011 + (c111 - c011) * u;
        let y0v = x00 + (x10 - x00) * v;
        let y1v = x01 + (x11 - x01) * v;
        out[i] = (y0v + (y1v - y0v) * w).clamp(-1.0, 1.0);
    }
}

/// Evaluate 3D value noise across `len` (1..=8) lanes, bit-for-bit identical
/// to calling [`value_noise3`] per lane.
#[inline]
pub fn value_noise3_x8(
    xs: &[f32; 8],
    ys: &[f32; 8],
    zs: &[f32; 8],
    len: usize,
    seed: i32,
    same_yz: bool,
    out: &mut [f32; 8],
) {
    if !same_yz {
        for i in 0..len {
            out[i] = value_noise3(xs[i], ys[i], zs[i], seed);
        }
        return;
    }

    let y = ys[0];
    let z = zs[0];
    if !coords_safe(&[y, z]) {
        for i in 0..len {
            out[i] = 0.5;
        }
        return;
    }

    let y0 = floor_i(y);
    let z0 = floor_i(z);
    let fy = y - y0 as f32;
    let fz = z - z0 as f32;
    let v = smoothstep(fy);
    let w = smoothstep(fz);
    let y1 = y0.wrapping_add(1);
    let z1 = z0.wrapping_add(1);

    let hs = (seed as u32).wrapping_mul(1_442_695_041);
    let hy0 = (y0 as u32).wrapping_mul(1_103_515_245);
    let hy1 = (y1 as u32).wrapping_mul(1_103_515_245);
    let hz0 = (z0 as u32).wrapping_mul(668_265_263).wrapping_add(hs);
    let hz1 = (z1 as u32).wrapping_mul(668_265_263).wrapping_add(hs);

    let h00 = hy0.wrapping_add(hz0);
    let h10 = hy1.wrapping_add(hz0);
    let h01 = hy0.wrapping_add(hz1);
    let h11 = hy1.wrapping_add(hz1);

    let mut cached_x0 = i32::MIN;
    let mut has_cache = false;
    let mut c000 = 0.0f32;
    let mut c100 = 0.0f32;
    let mut c010 = 0.0f32;
    let mut c110 = 0.0f32;
    let mut c001 = 0.0f32;
    let mut c101 = 0.0f32;
    let mut c011 = 0.0f32;
    let mut c111 = 0.0f32;

    for i in 0..len {
        let x = xs[i];
        if !x.is_finite() || (x as f64).abs() >= MAX_SAFE_LATTICE_COORD {
            out[i] = 0.5;
            continue;
        }
        let x0 = floor_i(x);
        if !has_cache || x0 != cached_x0 {
            let x1 = x0.wrapping_add(1);
            if has_cache && x0 == cached_x0.wrapping_add(1) {
                c000 = c100;
                c010 = c110;
                c001 = c101;
                c011 = c111;
                c100 = hash01_3_with_yz(x1, h00);
                c110 = hash01_3_with_yz(x1, h10);
                c101 = hash01_3_with_yz(x1, h01);
                c111 = hash01_3_with_yz(x1, h11);
            } else {
                c000 = hash01_3_with_yz(x0, h00);
                c100 = hash01_3_with_yz(x1, h00);
                c010 = hash01_3_with_yz(x0, h10);
                c110 = hash01_3_with_yz(x1, h10);
                c001 = hash01_3_with_yz(x0, h01);
                c101 = hash01_3_with_yz(x1, h01);
                c011 = hash01_3_with_yz(x0, h11);
                c111 = hash01_3_with_yz(x1, h11);
            }
            cached_x0 = x0;
            has_cache = true;
        }
        let u = smoothstep(x - x0 as f32);
        let x00 = c000 + (c100 - c000) * u;
        let x10 = c010 + (c110 - c010) * u;
        let x01 = c001 + (c101 - c001) * u;
        let x11 = c011 + (c111 - c011) * u;
        let y0v = x00 + (x10 - x00) * v;
        let y1v = x01 + (x11 - x01) * v;
        out[i] = y0v + (y1v - y0v) * w;
    }
}

/// Evaluate 3D FBM across `len` (1..=8) lanes, bit-for-bit identical to
/// calling [`fbm3_params`] per lane.
#[allow(clippy::too_many_arguments)]
pub fn fbm3_params_x8(
    xs: &[f32; 8],
    ys: &[f32; 8],
    zs: &[f32; 8],
    len: usize,
    seed: i32,
    frequency: f32,
    octaves: u32,
    lacunarity: f32,
    gain: f32,
    use_perlin: bool,
    ridged: bool,
    out: &mut [f32; 8],
) {
    let same_yz = len <= 1
        || (ys[1..len].iter().all(|&v| v.to_bits() == ys[0].to_bits())
            && zs[1..len].iter().all(|&v| v.to_bits() == zs[0].to_bits()));
    if !same_yz {
        for i in 0..len {
            out[i] = fbm3_params(
                xs[i],
                ys[i],
                zs[i],
                seed,
                frequency,
                octaves,
                lacunarity,
                gain,
                use_perlin,
                ridged,
            );
        }
        return;
    }

    let octaves = octaves.clamp(1, 8);
    let mut sum = [0.0f32; 8];
    let mut norm = [0.0f32; 8];
    let mut active = [true; 8];
    let mut sxs = [0.0f32; 8];
    let mut sys = [0.0f32; 8];
    let mut szs = [0.0f32; 8];
    let mut samples = [0.0f32; 8];

    let mut amp = 1.0f32;
    let mut freq = frequency;
    for o in 0..octaves {
        let s = seed.wrapping_add(o as i32 * 101);
        let sy = ys[0] * freq;
        let sz = zs[0] * freq;
        if !coords_safe(&[sy, sz]) {
            break;
        }
        let mut any_active = false;
        for i in 0..len {
            if active[i] {
                let sx = xs[i] * freq;
                if !sx.is_finite() || (sx as f64).abs() >= MAX_SAFE_LATTICE_COORD {
                    active[i] = false;
                } else {
                    sxs[i] = sx;
                    sys[i] = sy;
                    szs[i] = sz;
                    any_active = true;
                }
            }
            if !active[i] {
                sxs[i] = 0.0;
                sys[i] = sy;
                szs[i] = sz;
            }
        }
        if !any_active {
            break;
        }

        if use_perlin {
            perlin3_x8(&sxs, &sys, &szs, len, s, true, &mut samples);
        } else {
            value_noise3_x8(&sxs, &sys, &szs, len, s, true, &mut samples);
            for i in 0..len {
                samples[i] = samples[i] * 2.0 - 1.0;
            }
        }

        if ridged {
            for i in 0..len {
                if active[i] {
                    let r = 1.0 - samples[i].abs();
                    sum[i] += amp * (r * r);
                    norm[i] += amp;
                }
            }
        } else {
            for i in 0..len {
                if active[i] {
                    sum[i] += amp * samples[i];
                    norm[i] += amp;
                }
            }
        }
        amp *= gain;
        freq *= lacunarity;
    }

    for i in 0..len {
        out[i] = if norm[i] <= 0.0 {
            0.0
        } else if ridged {
            (sum[i] / norm[i]).clamp(0.0, 1.0)
        } else {
            (sum[i] / norm[i]).clamp(-1.0, 1.0)
        };
    }
}

/// Evaluate 2D Perlin noise across `len` (1..=8) lanes, bit-for-bit identical
/// to calling [`perlin2`] per lane.
#[inline]
pub fn perlin2_x8(
    xs: &[f32; 8],
    zs: &[f32; 8],
    len: usize,
    seed: i32,
    same_z: bool,
    out: &mut [f32; 8],
) {
    if !same_z {
        for i in 0..len {
            out[i] = perlin2(xs[i], zs[i], seed);
        }
        return;
    }
    let z = zs[0];
    if !z.is_finite() || (z as f64).abs() >= MAX_SAFE_LATTICE_COORD {
        for i in 0..len {
            out[i] = 0.0;
        }
        return;
    }
    let z0 = floor_i(z);
    let fz = z - z0 as f32;
    let v = quintic(fz);
    let z1 = z0.wrapping_add(1);
    let hs = (seed as u32).wrapping_mul(1_442_695_041);
    let hz0 = (z0 as u32).wrapping_mul(668_265_263).wrapping_add(hs);
    let hz1 = (z1 as u32).wrapping_mul(668_265_263).wrapping_add(hs);

    let mut cached_x0 = i32::MIN;
    let mut has_cache = false;
    let mut h00 = 0u32;
    let mut h10 = 0u32;
    let mut h01 = 0u32;
    let mut h11 = 0u32;

    for i in 0..len {
        let x = xs[i];
        if !x.is_finite() || (x as f64).abs() >= MAX_SAFE_LATTICE_COORD {
            out[i] = 0.0;
            continue;
        }
        let x0 = floor_i(x);
        if !has_cache || x0 != cached_x0 {
            let x1 = x0.wrapping_add(1);
            if has_cache && x0 == cached_x0.wrapping_add(1) {
                h00 = h10;
                h01 = h11;
                h10 = hash_u32_3_with_yz(x1, hz0);
                h11 = hash_u32_3_with_yz(x1, hz1);
            } else {
                h00 = hash_u32_3_with_yz(x0, hz0);
                h10 = hash_u32_3_with_yz(x1, hz0);
                h01 = hash_u32_3_with_yz(x0, hz1);
                h11 = hash_u32_3_with_yz(x1, hz1);
            }
            cached_x0 = x0;
            has_cache = true;
        }
        let fx = x - x0 as f32;
        let u = quintic(fx);
        let g00 = grad2(h00, fx, fz);
        let g10 = grad2(h10, fx - 1.0, fz);
        let g01 = grad2(h01, fx, fz - 1.0);
        let g11 = grad2(h11, fx - 1.0, fz - 1.0);
        let nx0 = g00 + (g10 - g00) * u;
        let nx1 = g01 + (g11 - g01) * u;
        out[i] = ((nx0 + (nx1 - nx0) * v) * std::f32::consts::SQRT_2).clamp(-1.0, 1.0);
    }
}

/// Evaluate 2D value noise across `len` (1..=8) lanes, bit-for-bit identical
/// to calling [`value_noise2`] per lane.
#[inline]
pub fn value_noise2_x8(
    xs: &[f32; 8],
    zs: &[f32; 8],
    len: usize,
    seed: i32,
    same_z: bool,
    out: &mut [f32; 8],
) {
    if !same_z {
        for i in 0..len {
            out[i] = value_noise2(xs[i], zs[i], seed);
        }
        return;
    }
    let z = zs[0];
    if !z.is_finite() || (z as f64).abs() >= MAX_SAFE_LATTICE_COORD {
        for i in 0..len {
            out[i] = 0.5;
        }
        return;
    }
    let z0 = floor_i(z);
    let fz = z - z0 as f32;
    let v = smoothstep(fz);
    let z1 = z0.wrapping_add(1);
    let hs = (seed as u32).wrapping_mul(1_442_695_041);
    let hz0 = (z0 as u32).wrapping_mul(668_265_263).wrapping_add(hs);
    let hz1 = (z1 as u32).wrapping_mul(668_265_263).wrapping_add(hs);

    let mut cached_x0 = i32::MIN;
    let mut has_cache = false;
    let mut a = 0.0f32;
    let mut b = 0.0f32;
    let mut c = 0.0f32;
    let mut d = 0.0f32;

    for i in 0..len {
        let x = xs[i];
        if !x.is_finite() || (x as f64).abs() >= MAX_SAFE_LATTICE_COORD {
            out[i] = 0.5;
            continue;
        }
        let x0 = floor_i(x);
        if !has_cache || x0 != cached_x0 {
            let x1 = x0.wrapping_add(1);
            if has_cache && x0 == cached_x0.wrapping_add(1) {
                a = b;
                c = d;
                b = hash01_3_with_yz(x1, hz0);
                d = hash01_3_with_yz(x1, hz1);
            } else {
                a = hash01_3_with_yz(x0, hz0);
                b = hash01_3_with_yz(x1, hz0);
                c = hash01_3_with_yz(x0, hz1);
                d = hash01_3_with_yz(x1, hz1);
            }
            cached_x0 = x0;
            has_cache = true;
        }
        let u = smoothstep(x - x0 as f32);
        out[i] = (a + (b - a) * u) * (1.0 - v) + (c + (d - c) * u) * v;
    }
}

/// Evaluate 2D FBM across `len` (1..=8) lanes, bit-for-bit identical to
/// calling [`fbm2_params`] per lane.
#[allow(clippy::too_many_arguments)]
pub fn fbm2_params_x8(
    xs: &[f32; 8],
    zs: &[f32; 8],
    len: usize,
    seed: i32,
    frequency: f32,
    octaves: u32,
    lacunarity: f32,
    gain: f32,
    use_perlin: bool,
    ridged: bool,
    out: &mut [f32; 8],
) {
    let same_z =
        len <= 1 || zs[1..len].iter().all(|&v| v.to_bits() == zs[0].to_bits());
    if !same_z {
        for i in 0..len {
            out[i] = fbm2_params(
                xs[i],
                zs[i],
                seed,
                frequency,
                octaves,
                lacunarity,
                gain,
                use_perlin,
                ridged,
            );
        }
        return;
    }

    let octaves = octaves.clamp(1, 8);
    let mut sum = [0.0f32; 8];
    let mut norm = [0.0f32; 8];
    let mut active = [true; 8];
    let mut sxs = [0.0f32; 8];
    let mut szs = [0.0f32; 8];
    let mut samples = [0.0f32; 8];

    let mut amp = 1.0f32;
    let mut freq = frequency;
    for o in 0..octaves {
        let s = seed.wrapping_add(o as i32 * 101);
        let sz = zs[0] * freq;
        if !sz.is_finite() || (sz as f64).abs() >= MAX_SAFE_LATTICE_COORD {
            break;
        }
        let mut any_active = false;
        for i in 0..len {
            if active[i] {
                let sx = xs[i] * freq;
                if !sx.is_finite() || (sx as f64).abs() >= MAX_SAFE_LATTICE_COORD {
                    active[i] = false;
                } else {
                    sxs[i] = sx;
                    szs[i] = sz;
                    any_active = true;
                }
            }
            if !active[i] {
                sxs[i] = 0.0;
                szs[i] = sz;
            }
        }
        if !any_active {
            break;
        }

        if use_perlin {
            perlin2_x8(&sxs, &szs, len, s, true, &mut samples);
        } else {
            value_noise2_x8(&sxs, &szs, len, s, true, &mut samples);
            for i in 0..len {
                samples[i] = samples[i] * 2.0 - 1.0;
            }
        }

        if ridged {
            for i in 0..len {
                if active[i] {
                    let r = 1.0 - samples[i].abs();
                    sum[i] += amp * (r * r);
                    norm[i] += amp;
                }
            }
        } else {
            for i in 0..len {
                if active[i] {
                    sum[i] += amp * samples[i];
                    norm[i] += amp;
                }
            }
        }
        amp *= gain;
        freq *= lacunarity;
    }

    for i in 0..len {
        out[i] = if norm[i] <= 0.0 {
            0.0
        } else if ridged {
            (sum[i] / norm[i]).clamp(0.0, 1.0)
        } else {
            (sum[i] / norm[i]).clamp(-1.0, 1.0)
        };
    }
}
