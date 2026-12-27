//! Minimal zero-dependency radix-2 Cooley-Tukey 1D & 3D FFT.
//!
//! Replaces the `rustfft` crate (~164 KB of WASM code) for the two call sites
//! in Nucleation (`diff::align` 3D cross-correlation and `fingerprint::footprint`
//! 32^3 spectral descriptor), both of which operate on power-of-2 dimensions.

use std::f64::consts::PI;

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
    #[allow(clippy::should_implement_trait)]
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

/// Transforms at least this large (in elements) run on the rayon pool.
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_MIN: usize = 1 << 17;

/// Twiddle factors of every radix-2 stage of a length-`n` transform, stage by
/// stage: the stage combining halves of length `h` reads `[h - 1, 2h - 1)`.
/// Computed in f64 rather than by repeated f32 multiplication, whose error
/// grows with the transform length.
struct Twiddles(Vec<Complex32>);

impl Twiddles {
    fn new(n: usize, inverse: bool) -> Self {
        debug_assert!(n.is_power_of_two(), "fft length must be a power of 2");
        let sign = if inverse { 1.0 } else { -1.0 };
        let mut table = Vec::with_capacity(n.saturating_sub(1));
        let mut half = 1usize;
        while half < n {
            for i in 0..half {
                let (sin, cos) = (sign * PI * i as f64 / half as f64).sin_cos();
                table.push(Complex32::new(cos as f32, sin as f32));
            }
            half *= 2;
        }
        Self(table)
    }

    #[inline]
    fn stage(&self, half: usize) -> &[Complex32] {
        &self.0[half - 1..2 * half - 1]
    }
}

/// Call `swap(i, j)` for each index pair the bit-reversal permutation exchanges.
fn bit_reverse(n: usize, mut swap: impl FnMut(usize, usize)) {
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            swap(i, j);
        }
    }
}

fn transform_line(buf: &mut [Complex32], twiddles: &Twiddles) {
    let n = buf.len();
    bit_reverse(n, |i, j| buf.swap(i, j));
    let mut half = 1usize;
    while half < n {
        let stage = twiddles.stage(half);
        for chunk in buf.chunks_exact_mut(2 * half) {
            let (lo, hi) = chunk.split_at_mut(half);
            for ((u, v), &w) in lo.iter_mut().zip(hi).zip(stage) {
                let t = v.mul(w);
                *v = Complex32::new(u.re - t.re, u.im - t.im);
                *u = Complex32::new(u.re + t.re, u.im + t.im);
            }
        }
        half *= 2;
    }
}

/// One butterfly applied across two whole rows that share a twiddle.
#[inline]
fn butterfly_rows(lo: &mut [Complex32], hi: &mut [Complex32], w: Complex32) {
    for (u, v) in lo.iter_mut().zip(hi) {
        let t = v.mul(w);
        *v = Complex32::new(u.re - t.re, u.im - t.im);
        *u = Complex32::new(u.re + t.re, u.im + t.im);
    }
}

/// Transform along the outer axis of `data`, whose entries are contiguous rows
/// of `row` elements: every butterfly runs over whole rows, so no strided
/// column is ever gathered. `data` must already be in bit-reversed row order.
/// Depth-first, so sub-transforms finish while they are still in cache.
fn transform_rows(data: &mut [Complex32], row: usize, twiddles: &Twiddles) {
    let rows = data.len() / row;
    if rows <= 1 {
        return;
    }
    let half = rows / 2;
    let size = data.len();
    let (lo, hi) = data.split_at_mut(half * row);
    let stage = twiddles.stage(half);
    #[cfg(not(target_arch = "wasm32"))]
    if size >= PARALLEL_MIN {
        use rayon::prelude::*;
        rayon::join(
            || transform_rows(lo, row, twiddles),
            || transform_rows(hi, row, twiddles),
        );
        lo.par_chunks_mut(row)
            .zip(hi.par_chunks_mut(row))
            .zip(stage)
            .for_each(|((lo, hi), &w)| butterfly_rows(lo, hi, w));
        return;
    }
    let _ = size;
    transform_rows(lo, row, twiddles);
    transform_rows(hi, row, twiddles);
    for ((lo, hi), &w) in lo.chunks_mut(row).zip(hi.chunks_mut(row)).zip(stage) {
        butterfly_rows(lo, hi, w);
    }
}

fn reverse_rows(data: &mut [Complex32], row: usize) {
    bit_reverse(data.len() / row, |i, j| {
        let (head, tail) = data.split_at_mut(j * row);
        head[i * row..(i + 1) * row].swap_with_slice(&mut tail[..row]);
    });
}

/// In-place unnormalized radix-2 Cooley-Tukey 1D FFT. `buf.len()` must be a power of 2.
pub fn fft_1d(buf: &mut [Complex32], inverse: bool) {
    if buf.len() > 1 {
        transform_line(buf, &Twiddles::new(buf.len(), inverse));
    }
}

/// In-place unnormalized 3D FFT over a `[n[0], n[1], n[2]]` cube indexed as
/// `i + n[0] * (j + n[1] * k)`. Each axis length must be a power of 2.
pub fn fft_3d(cube: &mut [Complex32], n: [usize; 3], inverse: bool) {
    fft_3d_padded(cube, n, n, inverse);
}

/// [`fft_3d`] of a cube that is zero outside its leading `used` box: lines
/// known to be all zero are skipped.
pub(crate) fn fft_3d_padded(
    cube: &mut [Complex32],
    n: [usize; 3],
    used: [usize; 3],
    inverse: bool,
) {
    let plane = n[0] * n[1];
    if plane == 0 || n[2] == 0 {
        return;
    }
    let [tx, ty, tz] = n.map(|len| Twiddles::new(len, inverse));
    // X lines, then Y as rows of X, one Z plane at a time.
    let per_plane = |slab: &mut [Complex32]| {
        if n[0] > 1 {
            for line in slab.chunks_exact_mut(n[0]).take(used[1]) {
                transform_line(line, &tx);
            }
        }
        reverse_rows(slab, n[0]);
        transform_rows(slab, n[0], &ty);
    };
    #[cfg(not(target_arch = "wasm32"))]
    let parallel = cube.len() >= PARALLEL_MIN;
    #[cfg(target_arch = "wasm32")]
    let parallel = false;
    if parallel {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use rayon::prelude::*;
            cube.par_chunks_exact_mut(plane)
                .take(used[2])
                .for_each(per_plane);
        }
    } else {
        cube.chunks_exact_mut(plane).take(used[2]).for_each(per_plane);
    }
    // Z as rows of whole planes.
    reverse_rows(cube, plane);
    transform_rows(cube, plane, &tz);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(n: usize) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let i = i as f32;
                Complex32::new((i * 0.37).sin(), (i * 0.11).cos() * 0.5)
            })
            .collect()
    }

    /// Direct O(n^2) evaluation of one output bin.
    fn dft_bin(cube: &[Complex32], n: [usize; 3], bin: [usize; 3]) -> (f64, f64) {
        let mut acc = (0.0f64, 0.0f64);
        for k in 0..n[2] {
            for j in 0..n[1] {
                for i in 0..n[0] {
                    let c = cube[i + n[0] * (j + n[1] * k)];
                    let turn = (i * bin[0]) as f64 / n[0] as f64
                        + (j * bin[1]) as f64 / n[1] as f64
                        + (k * bin[2]) as f64 / n[2] as f64;
                    let (s, co) = (-2.0 * PI * turn).sin_cos();
                    acc.0 += c.re as f64 * co - c.im as f64 * s;
                    acc.1 += c.re as f64 * s + c.im as f64 * co;
                }
            }
        }
        acc
    }

    #[test]
    fn fft_3d_matches_the_definition_on_uneven_axes() {
        let n = [8usize, 4, 16];
        let input = wave(n.iter().product());
        let mut out = input.clone();
        fft_3d(&mut out, n, false);
        for bin in [[0, 0, 0], [1, 0, 0], [0, 3, 0], [0, 0, 5], [7, 2, 11]] {
            let (re, im) = dft_bin(&input, n, bin);
            let got = out[bin[0] + n[0] * (bin[1] + n[1] * bin[2])];
            assert!((got.re as f64 - re).abs() < 1e-2, "{bin:?}");
            assert!((got.im as f64 - im).abs() < 1e-2, "{bin:?}");
        }
    }

    #[test]
    fn inverse_undoes_forward_and_padding_is_equivalent() {
        // Large enough to take the parallel path on native.
        let n = [64usize, 32, 128];
        let used = [20usize, 9, 33];
        let total: usize = n.iter().product();
        let mut input = wave(total);
        for (at, c) in input.iter_mut().enumerate() {
            let (i, j, k) = (at % n[0], at / n[0] % n[1], at / (n[0] * n[1]));
            if i >= used[0] || j >= used[1] || k >= used[2] {
                *c = Complex32::default();
            }
        }
        let mut full = input.clone();
        let mut padded = input.clone();
        fft_3d(&mut full, n, false);
        fft_3d_padded(&mut padded, n, used, false);
        assert!(full.iter().zip(&padded).all(|(a, b)| a.re == b.re && a.im == b.im));
        fft_3d(&mut full, n, true);
        for (a, b) in full.iter().zip(&input) {
            assert!((a.re / total as f32 - b.re).abs() < 1e-5);
            assert!((a.im / total as f32 - b.im).abs() < 1e-5);
        }
    }
}
