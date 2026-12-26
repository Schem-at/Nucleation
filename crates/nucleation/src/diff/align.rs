//! Alignment: find the translation that best maps A-cells onto B-cells.

use crate::diff::cells::CellSet;
use crate::diff::{AlignOptions, IVec3};
use crate::universal_schematic::state_cells::bounds;
use crate::utils::fft::{fft_3d, fft_3d_padded, Complex32};
use rustc_hash::FxHashMap;

/// Deterministic preference among equally good offsets: the shortest move,
/// then the lexicographically smallest.
fn tie_key(t: IVec3) -> (u64, IVec3) {
    let len = |v: i32| v.unsigned_abs() as u64;
    (len(t.0) + len(t.1) + len(t.2), t)
}

/// Hough anchor-voting. Returns (best translation, peak/runner-up margin).
/// margin is `f32::INFINITY` for a single candidate, `0.0` when there are no
/// shared anchor tokens (caller may fall back to FFT).
pub(crate) fn hough_translate(a: &CellSet, b: &CellSet, opts: &AlignOptions) -> (IVec3, f32) {
    let tokens = a.token_limit().max(b.token_limit());
    let count = |set: &CellSet| {
        let mut counts = vec![0usize; tokens];
        for &tok in set.tokens() {
            counts[tok as usize] += 1;
        }
        counts
    };
    let (a_count, b_count) = (count(a), count(b));
    let is_anchor = |tok: u32| {
        let tok = tok as usize;
        (1..=opts.anchor_max_count).contains(&a_count[tok])
            && (1..=opts.anchor_max_count).contains(&b_count[tok])
    };

    let mut b_by_token: FxHashMap<u32, Vec<IVec3>> = FxHashMap::default();
    for (&p, &tok) in b.positions().iter().zip(b.tokens()) {
        if is_anchor(tok) {
            b_by_token.entry(tok).or_default().push(p);
        }
    }
    let mut votes: FxHashMap<IVec3, u32> = FxHashMap::default();
    for (&p, &tok) in a.positions().iter().zip(a.tokens()) {
        if is_anchor(tok) {
            for q in &b_by_token[&tok] {
                *votes.entry((q.0 - p.0, q.1 - p.1, q.2 - p.2)).or_default() += 1;
            }
        }
    }

    let mut best: Option<(IVec3, u32)> = None;
    let mut runner_up = 0u32;
    for (t, n) in votes {
        match best {
            Some((_, top)) if n < top => runner_up = runner_up.max(n),
            Some((bt, top)) if n == top => {
                runner_up = top;
                if tie_key(t) < tie_key(bt) {
                    best = Some((t, n));
                }
            }
            _ => {
                runner_up = best.map_or(0, |(_, top)| top);
                best = Some((t, n));
            }
        }
    }
    match best {
        None => ((0, 0, 0), 0.0),
        Some((t, _)) if runner_up == 0 => (t, f32::INFINITY),
        Some((t, n)) => (t, n as f32 / runner_up as f32),
    }
}

/// Bounding box of a cell set, block-pooled by `stride`: a coarse cell is
/// occupied if any fine cell falls in it.
struct Pooled {
    min: IVec3,
    dims: [usize; 3],
    stride: usize,
}

impl Pooled {
    /// None if empty or, after pooling, larger than `limit` on any axis.
    fn new(cells: &CellSet, limit: usize, stride: usize) -> Option<Self> {
        let (min, max) = bounds(cells.positions())?;
        let dims = [
            (max.0 as i64 - min.0 as i64) as usize / stride + 1,
            (max.1 as i64 - min.1 as i64) as usize / stride + 1,
            (max.2 as i64 - min.2 as i64) as usize / stride + 1,
        ];
        (dims.iter().all(|&d| d <= limit)).then_some(Self { min, dims, stride })
    }

    fn for_each(&self, cells: &CellSet, mut visit: impl FnMut([usize; 3])) {
        for p in cells.positions() {
            visit([
                (p.0 - self.min.0) as usize / self.stride,
                (p.1 - self.min.1) as usize / self.stride,
                (p.2 - self.min.2) as usize / self.stride,
            ]);
        }
    }
}

/// Turn the spectrum `z` of `a + i*b` (both real) into that of the
/// cross-correlation of `a` with `b`, pairing each bin with its mirror.
#[inline]
fn cross_spectrum(z: Complex32, mirror: Complex32) -> Complex32 {
    let a = Complex32::new((z.re + mirror.re) * 0.5, (z.im - mirror.im) * 0.5);
    let b = Complex32::new((z.im + mirror.im) * 0.5, (mirror.re - z.re) * 0.5);
    a.conj().mul(b)
}

/// Combine plane `z` with its mirror plane `n - z` (distinct buffers).
fn combine_planes(plane: &mut [Complex32], mirror: &mut [Complex32], [nx, ny]: [usize; 2]) {
    for j in 0..ny {
        let mj = (ny - j) % ny;
        for i in 0..nx {
            let (at, m) = (i + nx * j, (nx - i) % nx + nx * mj);
            let p = cross_spectrum(plane[at], mirror[m]);
            plane[at] = p;
            // The correlation is real, so its spectrum is conjugate-symmetric.
            mirror[m] = p.conj();
        }
    }
}

/// Combine a plane that is its own mirror (`z == 0` or `n / 2`).
fn combine_self_plane(plane: &mut [Complex32], [nx, ny]: [usize; 2]) {
    for j in 0..ny {
        let mj = (ny - j) % ny;
        for i in 0..nx {
            let (at, m) = (i + nx * j, (nx - i) % nx + nx * mj);
            if at <= m {
                let p = cross_spectrum(plane[at], plane[m]);
                plane[at] = p;
                if at != m {
                    plane[m] = p.conj();
                }
            }
        }
    }
}

/// Cross-correlate two occupancy grids and return the integer shift (in grid
/// cells) that overlaps the most occupied cells of `a` with `b`.
///
/// Both grids are real, so they travel as the two halves of one complex
/// buffer: one forward transform and one buffer instead of two and three.
fn correlate(a: &CellSet, pa: &Pooled, b: &CellSet, pb: &Pooled) -> IVec3 {
    let (da, db) = (pa.dims, pb.dims);
    // Every shift in `-(da - 1)..db` needs a slot of its own.
    let n = [0, 1, 2].map(|axis| (da[axis] + db[axis] - 1).next_power_of_two());
    let total = n[0] * n[1] * n[2];
    let mut cube = vec![Complex32::default(); total];
    let at = |[i, j, k]: [usize; 3]| i + n[0] * (j + n[1] * k);
    pa.for_each(a, |c| cube[at(c)].re = 1.0);
    pb.for_each(b, |c| cube[at(c)].im = 1.0);

    let used = [0, 1, 2].map(|axis| da[axis].max(db[axis]));
    fft_3d_padded(&mut cube, n, used, false);

    let (plane, face) = (n[0] * n[1], [n[0], n[1]]);
    let (first, rest) = cube.split_at_mut(plane);
    combine_self_plane(first, face);
    if n[2] > 1 {
        let (low, high) = rest.split_at_mut((n[2] / 2 - 1) * plane);
        let (middle, high) = high.split_at_mut(plane);
        combine_self_plane(middle, face);
        #[cfg(not(target_arch = "wasm32"))]
        {
            use rayon::prelude::*;
            low.par_chunks_exact_mut(plane)
                .zip(high.par_chunks_exact_mut(plane).rev())
                .for_each(|(p, m)| combine_planes(p, m, face));
        }
        #[cfg(target_arch = "wasm32")]
        for (p, m) in low
            .chunks_exact_mut(plane)
            .zip(high.chunks_exact_mut(plane).rev())
        {
            combine_planes(p, m, face);
        }
    }
    fft_3d(&mut cube, n, true);

    // Each bin is `total` times a whole number of overlapping cells: treat
    // peaks within half a cell as equal, so rounding noise never decides.
    let peak = cube.iter().fold(f32::MIN, |m, c| m.max(c.re));
    let cut = peak - 0.5 * total as f32;
    let shift = |v: usize, axis: usize| {
        if v < db[axis] {
            v as i32
        } else {
            v as i32 - n[axis] as i32
        }
    };
    cube.iter()
        .enumerate()
        .filter(|(_, c)| c.re >= cut)
        .map(|(i, _)| {
            (
                shift(i % n[0], 0),
                shift(i / n[0] % n[1], 1),
                shift(i / plane, 2),
            )
        })
        .min_by_key(|&s| tie_key(s))
        .unwrap_or((0, 0, 0))
}

/// FFT cross-correlation: exact translation aligning A-cells onto B-cells, or
/// None if either is empty / larger than `limit` on any axis.
pub(crate) fn fft_translate(a: &CellSet, b: &CellSet, limit: usize) -> Option<IVec3> {
    fft_translate_pooled(a, b, limit, 1)
}

/// Coarse FFT alignment for builds too large for the exact grid: block-pool the
/// occupancy by an integer `stride` so both grids fit `limit`, correlate, and
/// return `(approximate translation, stride)`. The caller refines the offset
/// within ±stride to snap to the exact translation. None if either is empty.
///
/// Peak memory is bounded: each pooled grid is ≤ `limit` on every axis.
pub(crate) fn fft_translate_downsampled(
    a: &CellSet,
    b: &CellSet,
    limit: usize,
) -> Option<(IVec3, usize)> {
    if limit < 2 {
        return None;
    }
    let span = |cells: &CellSet| {
        let (lo, hi) = bounds(cells.positions())?;
        let len = |lo: i32, hi: i32| (hi as i64 - lo as i64) as usize;
        Some(len(lo.0, hi.0).max(len(lo.1, hi.1)).max(len(lo.2, hi.2)))
    };
    // stride so that span/stride + 1 <= limit on every axis.
    let stride = span(a)?.max(span(b)?) / limit + 1;
    Some((fft_translate_pooled(a, b, limit, stride)?, stride))
}

fn fft_translate_pooled(a: &CellSet, b: &CellSet, limit: usize, stride: usize) -> Option<IVec3> {
    let pa = Pooled::new(a, limit, stride)?;
    let pb = Pooled::new(b, limit, stride)?;
    let s = correlate(a, &pa, b, &pb);
    let stride = stride as i32;
    Some((
        pb.min.0 - pa.min.0 + s.0 * stride,
        pb.min.1 - pa.min.1 + s.1 * stride,
        pb.min.2 - pa.min.2 + s.2 * stride,
    ))
}
