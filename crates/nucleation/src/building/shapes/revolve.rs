use super::{ParametricShape, Shape};

/// Capped solid of revolution in block-centre coordinates.
/// Each [height, radius] station is relative to the origin along the axis.
/// Radii interpolate linearly. A zero end radius makes a pointed tip.
#[derive(Clone, Debug)]
pub struct Revolve {
    origin: [f64; 3],
    axis: [f64; 3],
    profile: Vec<[f64; 2]>,
    lo: [i32; 3],
    hi: [i32; 3],
}

impl Revolve {
    pub fn new(origin: [f64; 3], axis: [f64; 3], profile: Vec<[f64; 2]>) -> Result<Self, String> {
        let length = axis[0].hypot(axis[1]).hypot(axis[2]);
        if !length.is_finite() || length == 0. || !origin.iter().all(|v| v.is_finite()) {
            return Err("revolve needs a finite origin and nonzero finite axis".into());
        }
        let axis = axis.map(|x| x / length);
        if profile.len() < 2
            || profile
                .iter()
                .any(|[h, r]| !h.is_finite() || !r.is_finite() || *r < 0.)
            || profile.windows(2).any(|w| w[0][0] >= w[1][0])
            || !profile.iter().any(|p| p[1] > 0.)
        {
            return Err("revolve requires at least two [height,radius] pairs with strictly increasing finite heights and nonnegative finite radii, at least one positive".into());
        }
        // Each world-space extremum lies on a station circle.
        let mut lo = [i32::MAX; 3];
        let mut hi = [i32::MIN; 3];
        for &[h, r] in &profile {
            for i in 0..3 {
                let c = origin[i] + axis[i] * h;
                let extent = r * axis[(i + 1) % 3].hypot(axis[(i + 2) % 3]);
                if c - extent < i32::MIN as f64 || c + extent > i32::MAX as f64 {
                    return Err("revolve exceeds the coordinate range".into());
                }
                lo[i] = lo[i].min((c - extent).floor() as i32);
                hi[i] = hi[i].max((c + extent).ceil() as i32);
            }
        }
        Ok(Self {
            origin,
            axis,
            profile,
            lo,
            hi,
        })
    }
    fn axial(&self, p: [f64; 3]) -> [f64; 2] {
        let q: [f64; 3] = std::array::from_fn(|i| p[i] - self.origin[i]);
        let h = q[0] * self.axis[0] + q[1] * self.axis[1] + q[2] * self.axis[2];
        let r2 = (0..3)
            .map(|i| (q[i] - self.axis[i] * h).powi(2))
            .sum::<f64>();
        [h, r2.sqrt()]
    }
    /// Exact Euclidean signed distance, negative inside. The rotation axis
    /// is not a surface. Only the profile and the two end disks contribute.
    #[allow(clippy::needless_range_loop)]
    pub fn signed_distance(&self, p: [f64; 3]) -> f64 {
        let [h, r] = self.axial(p);
        let stations = &self.profile;
        let last = stations.len() - 1;
        let cap = |[y, radius]: [f64; 2]| (h - y).powi(2) + (r - radius).max(0.).powi(2);
        let mut best = cap(stations[0]).min(cap(stations[last]));
        let idx = stations
            .partition_point(|point| point[0] <= h)
            .clamp(1, last);
        let [a, ra] = stations[idx - 1];
        let [b, rb] = stations[idx];
        let inside = h >= a && h <= b && r <= ra + (rb - ra) * ((h - a) / (b - a));
        // Walk outward from the local segment. Once the axial distance
        // exceeds the best hit, no further station can be nearer.
        let segment = |i: usize| {
            let [y, s] = stations[i];
            let dh = stations[i + 1][0] - y;
            let dr = stations[i + 1][1] - s;
            let u = h - y;
            let v = r - s;
            let t = ((u * dh + v * dr) / (dh * dh + dr * dr)).clamp(0., 1.);
            (u - t * dh).powi(2) + (v - t * dr).powi(2)
        };
        best = best.min(segment(idx - 1));
        for i in (0..idx - 1).rev() {
            if (h - stations[i + 1][0]).powi(2) >= best {
                break;
            }
            best = best.min(segment(i));
        }
        for i in idx..last {
            if (stations[i][0] - h).powi(2) >= best {
                break;
            }
            best = best.min(segment(i));
        }
        if inside {
            -best.sqrt()
        } else {
            best.sqrt()
        }
    }
}
impl Shape for Revolve {
    fn contains(&self, x: i32, y: i32, z: i32) -> bool {
        self.signed_distance([x, y, z].map(f64::from)) <= 0.
    }
    fn bounds(&self) -> (i32, i32, i32, i32, i32, i32) {
        let [x, y, z] = self.lo;
        let [u, v, w] = self.hi;
        (x, y, z, u, v, w)
    }
    fn for_each_point<F: FnMut(i32, i32, i32)>(&self, mut f: F) {
        let (x, y, z, u, v, w) = self.bounds();
        for j in y..=v {
            for k in z..=w {
                for i in x..=u {
                    if self.contains(i, j, k) {
                        f(i, j, k)
                    }
                }
            }
        }
    }
    fn points(&self) -> Vec<(i32, i32, i32)> {
        let mut cells = Vec::new();
        self.for_each_point(|x, y, z| cells.push((x, y, z)));
        cells
    }
    fn normal_at(&self, x: i32, y: i32, z: i32) -> (f64, f64, f64) {
        let p = [x, y, z].map(f64::from);
        let diff = |i: usize| {
            let mut q = p;
            q[i] += 0.001;
            let a = self.signed_distance(q);
            q[i] -= 0.002;
            a - self.signed_distance(q)
        };
        let g = [diff(0), diff(1), diff(2)];
        let n = g[0].hypot(g[1]).hypot(g[2]).max(1e-12);
        (g[0] / n, g[1] / n, g[2] / n)
    }
}
impl ParametricShape for Revolve {
    fn parameter_at(&self, x: i32, y: i32, z: i32) -> f64 {
        let start = self.profile[0][0];
        let end = self.profile.last().unwrap()[0];
        ((self.axial([x, y, z].map(f64::from))[0] - start) / (end - start)).clamp(0., 1.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revolve_distances_and_caps() {
        let s = Revolve::new(
            [1., 2., 3.],
            [2., 0., 0.],
            vec![[-4., 2.], [4., 2.], [6., 0.]],
        )
        .unwrap();
        assert_eq!(s.signed_distance([1., 2., 3.]), -2.);
        assert_eq!(s.signed_distance([-6., 8., 3.]), 5.);
        assert_eq!(s.normal_at(1, 4, 3), (0., 1., 0.));
        assert!((s.signed_distance([6., 4., 3.]) - 0.5f64.sqrt()).abs() < 1e-9);
        assert_eq!(s.parameter_at(2, 2, 3), 0.5);
        assert!(s.contains(7, 2, 3));
        assert!(!s.contains(7, 2, 4));
    }
    #[test]
    fn revolve_tilted_bounds() {
        let s = Revolve::new([0.; 3], [1., 2., -1.], vec![[-4., 1.], [0., 4.], [3., 0.]]).unwrap();
        let cells = s.points();
        let mut n = 0;
        for x in -9..=9 {
            for y in -9..=9 {
                for z in -9..=9 {
                    if s.contains(x, y, z) {
                        n += 1
                    }
                }
            }
        }
        assert_eq!(cells.len(), n);
        assert!(n > 50);
    }
}
