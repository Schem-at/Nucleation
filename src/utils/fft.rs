//! Minimal zero-dependency radix-2 Cooley-Tukey 1D & 3D FFT.
//!
//! Replaces the `rustfft` crate (~164 KB of WASM code) for the two call sites
//! in Nucleation (`diff::align` 3D cross-correlation and `fingerprint::footprint`
//! 32^3 spectral descriptor), both of which operate on power-of-2 dimensions.

use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, Default)]
pub struct Complex32 {
    pub re: f32,
    pub im: f32,
}

impl Complex32 {
    #[inline]
    pub const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }

    #[inline]
    pub fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }

    #[inline]
    pub fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }

    #[inline]
    pub fn norm(self) -> f32 {
        (self.re * self.re + self.im * self.im).sqrt()
    }
}

/// In-place unnormalized radix-2 Cooley-Tukey 1D FFT. `buf.len()` must be a power of 2.
pub fn fft_1d(buf: &mut [Complex32], inverse: bool) {
    let n = buf.len();
    debug_assert!(n.is_power_of_two(), "fft_1d length must be a power of 2");
    if n <= 1 {
        return;
    }

    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    let sign = if inverse { 1.0f32 } else { -1.0f32 };
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = sign * TAU / (len as f32);
        let wlen = Complex32::new(angle.cos(), angle.sin());
        for chunk in buf.chunks_exact_mut(len) {
            let mut w = Complex32::new(1.0, 0.0);
            for i in 0..half {
                let u = chunk[i];
                let v = chunk[i + half].mul(w);
                chunk[i] = Complex32::new(u.re + v.re, u.im + v.im);
                chunk[i + half] = Complex32::new(u.re - v.re, u.im - v.im);
                w = w.mul(wlen);
            }
        }
        len <<= 1;
    }
}

/// In-place unnormalized 3D FFT over a `[n[0], n[1], n[2]]` cube indexed as
/// `i + n[0] * (j + n[1] * k)`. Each axis length must be a power of 2.
pub fn fft_3d(cube: &mut [Complex32], n: [usize; 3], inverse: bool) {
    let idx = |i: usize, j: usize, k: usize| i + n[0] * (j + n[1] * k);
    let max_n = n[0].max(n[1]).max(n[2]);
    let mut line = vec![Complex32::default(); max_n];

    // X axis
    for k in 0..n[2] {
        for j in 0..n[1] {
            let row = &mut line[..n[0]];
            for i in 0..n[0] {
                row[i] = cube[idx(i, j, k)];
            }
            fft_1d(row, inverse);
            for i in 0..n[0] {
                cube[idx(i, j, k)] = row[i];
            }
        }
    }
    // Y axis
    for k in 0..n[2] {
        for i in 0..n[0] {
            let col = &mut line[..n[1]];
            for j in 0..n[1] {
                col[j] = cube[idx(i, j, k)];
            }
            fft_1d(col, inverse);
            for j in 0..n[1] {
                cube[idx(i, j, k)] = col[j];
            }
        }
    }
    // Z axis
    for j in 0..n[1] {
        for i in 0..n[0] {
            let depth = &mut line[..n[2]];
            for k in 0..n[2] {
                depth[k] = cube[idx(i, j, k)];
            }
            fft_1d(depth, inverse);
            for k in 0..n[2] {
                cube[idx(i, j, k)] = depth[k];
            }
        }
    }
}
