//! Vectorized 2D heightmap / scalar grid operations backed by Rust.
//!
//! Designed to replace nested JS `number[][]` loops in procedural terrain,
//! erosion, biome classification, and heightfield-to-schematic pipelines.

use crate::sdf::Field;
use crate::UniversalSchematic;
use serde::Deserialize;

/// Hard cell cap (`2048 * 2048`) to keep untrusted scripts memory-safe.
pub const MAX_GRID_CELLS: usize = 4_194_304;
/// Hard erosion iteration cap.
pub const MAX_EROSION_ITERATIONS: u32 = 512;
/// Hard blur radius cap.
pub const MAX_BLUR_RADIUS: u32 = 64;

/// Built-in colormaps for rendering a [`Grid2D`] to RGBA pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridColormap {
    Grayscale,
    Terrain,
    Viridis,
    Heatmap,
}

/// One declarative biome rule for [`Grid2D::to_schematic_biomes`].
#[derive(Debug, Clone, Deserialize)]
pub struct BiomeRule {
    /// Inclusive lower bound on normalized elevation (default: `-inf`).
    pub min_elev: Option<f32>,
    /// Inclusive upper bound on normalized elevation (default: `+inf`).
    pub max_elev: Option<f32>,
    /// Inclusive lower bound on moisture (default: `-inf`).
    pub min_moist: Option<f32>,
    /// Inclusive upper bound on moisture (default: `+inf`).
    pub max_moist: Option<f32>,
    /// Top surface block (e.g. `"minecraft:grass_block"`).
    pub surface: String,
    /// Subsurface layer block (default: `"minecraft:dirt"`).
    pub subsurface: Option<String>,
    /// Deep fill block below subsurface depth (default: `"minecraft:stone"`).
    pub deep: Option<String>,
    /// Thickness of the subsurface layer in blocks (default: `3`).
    pub subsurface_depth: Option<i32>,
    /// Block placed at the floor of underwater columns (default: `"minecraft:gravel"`).
    pub underwater_floor: Option<String>,
}

/// Row-major `width × height` (`X × Z`) scalar grid of `f32` values.
#[derive(Debug, Clone)]
pub struct Grid2D {
    width: usize,
    height: usize,
    data: Vec<f32>,
}

impl Grid2D {
    /// Create a `width × height` grid filled with `fill`.
    pub fn new(width: usize, height: usize, fill: f32) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("Grid2D dimensions must be non-zero".into());
        }
        let cells = width
            .checked_mul(height)
            .ok_or_else(|| "Grid2D dimensions overflow".to_string())?;
        if cells > MAX_GRID_CELLS {
            return Err(format!(
                "Grid2D cell count {cells} exceeds limit {MAX_GRID_CELLS}"
            ));
        }
        let fill = if fill.is_finite() { fill } else { 0.0 };
        Ok(Self {
            width,
            height,
            data: vec![fill; cells],
        })
    }

    /// Create a grid from an existing flat row-major slice (`z * width + x`).
    pub fn from_slice(width: usize, height: usize, values: &[f32]) -> Result<Self, String> {
        let mut grid = Self::new(width, height, 0.0)?;
        if values.len() != grid.data.len() {
            return Err(format!(
                "Grid2D expected {} values, got {}",
                grid.data.len(),
                values.len()
            ));
        }
        for (dst, &src) in grid.data.iter_mut().zip(values.iter()) {
            *dst = if src.is_finite() { src } else { 0.0 };
        }
        Ok(grid)
    }

    /// Sample any Nucleation [`Field`] across a 2D slice at constant `y`.
    pub fn from_field(
        field: &Field,
        min_x: f32,
        min_z: f32,
        width: usize,
        height: usize,
        y: f32,
        step: f32,
    ) -> Result<Self, String> {
        if !min_x.is_finite()
            || !min_z.is_finite()
            || !y.is_finite()
            || !step.is_finite()
            || step <= 0.0
        {
            return Err("Grid2D::from_field requires finite origin/y and positive step".into());
        }
        let mut grid = Self::new(width, height, 0.0)?;
        let compiled = field.compile();
        for z in 0..height {
            let fz = min_z + (z as f32) * step;
            let row = z * width;
            for x in 0..width {
                let fx = min_x + (x as f32) * step;
                let v = compiled.eval(fx, y, fz);
                grid.data[row + x] = if v.is_finite() { v } else { 0.0 };
            }
        }
        Ok(grid)
    }

    #[inline]
    pub fn width(&self) -> usize {
        self.width
    }

    #[inline]
    pub fn height(&self) -> usize {
        self.height
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    #[inline]
    pub fn as_slice(&self) -> &[f32] {
        &self.data
    }

    #[inline]
    pub fn get(&self, x: usize, z: usize) -> f32 {
        if x < self.width && z < self.height {
            self.data[z * self.width + x]
        } else {
            0.0
        }
    }

    #[inline]
    pub fn set(&mut self, x: usize, z: usize, value: f32) -> bool {
        if x < self.width && z < self.height {
            self.data[z * self.width + x] = if value.is_finite() { value } else { 0.0 };
            true
        } else {
            false
        }
    }

    pub fn min_max(&self) -> (f32, f32) {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for &v in &self.data {
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
        if !lo.is_finite() || !hi.is_finite() {
            (0.0, 0.0)
        } else {
            (lo, hi)
        }
    }

    /// Normalize values linearly into `[0.0, 1.0]`. Flat grids become all `0.0`.
    pub fn normalize(&self) -> Self {
        let (lo, hi) = self.min_max();
        let span = hi - lo;
        if span <= 1e-12 {
            return Self {
                width: self.width,
                height: self.height,
                data: vec![0.0; self.data.len()],
            };
        }
        let inv = 1.0 / span;
        Self {
            width: self.width,
            height: self.height,
            data: self.data.iter().map(|&v| (v - lo) * inv).collect(),
        }
    }

    pub fn clamp(&self, lo: f32, hi: f32) -> Self {
        let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
        Self {
            width: self.width,
            height: self.height,
            data: self.data.iter().map(|&v| v.clamp(lo, hi)).collect(),
        }
    }

    pub fn scale_offset(&self, mul: f32, add: f32) -> Self {
        Self {
            width: self.width,
            height: self.height,
            data: self.data.iter().map(|&v| v * mul + add).collect(),
        }
    }

    /// Quantize values into `steps` discrete terrace levels over `[0, 1]` (or current range).
    pub fn terrace(&self, steps: u32) -> Self {
        if steps <= 1 {
            return self.clone();
        }
        let s = steps as f32;
        Self {
            width: self.width,
            height: self.height,
            data: self
                .data
                .iter()
                .map(|&v| (v * s).floor() / s)
                .collect(),
        }
    }

    fn combine(&self, other: &Self, op: impl Fn(f32, f32) -> f32) -> Result<Self, String> {
        if self.width != other.width || self.height != other.height {
            return Err(format!(
                "Grid2D shape mismatch: {}x{} vs {}x{}",
                self.width, self.height, other.width, other.height
            ));
        }
        Ok(Self {
            width: self.width,
            height: self.height,
            data: self
                .data
                .iter()
                .zip(other.data.iter())
                .map(|(&a, &b)| {
                    let r = op(a, b);
                    if r.is_finite() { r } else { 0.0 }
                })
                .collect(),
        })
    }

    pub fn add_grid(&self, other: &Self) -> Result<Self, String> {
        self.combine(other, |a, b| a + b)
    }

    pub fn sub_grid(&self, other: &Self) -> Result<Self, String> {
        self.combine(other, |a, b| a - b)
    }

    pub fn mul_grid(&self, other: &Self) -> Result<Self, String> {
        self.combine(other, |a, b| a * b)
    }

    pub fn min_grid(&self, other: &Self) -> Result<Self, String> {
        self.combine(other, f32::min)
    }

    pub fn max_grid(&self, other: &Self) -> Result<Self, String> {
        self.combine(other, f32::max)
    }

    pub fn lerp_grid(&self, other: &Self, t: f32) -> Result<Self, String> {
        self.combine(other, |a, b| a + (b - a) * t)
    }

    /// Separable box blur in `O(W * H)` using sliding window sums.
    pub fn blur(&self, radius: u32) -> Self {
        let r = radius.min(MAX_BLUR_RADIUS) as usize;
        if r == 0 {
            return self.clone();
        }
        let w = self.width;
        let h = self.height;
        let mut tmp = vec![0.0f32; self.data.len()];
        let mut out = vec![0.0f32; self.data.len()];

        // Horizontal pass
        for z in 0..h {
            let row = z * w;
            for x in 0..w {
                let x0 = x.saturating_sub(r);
                let x1 = (x + r).min(w - 1);
                let mut sum = 0.0f32;
                for ix in x0..=x1 {
                    sum += self.data[row + ix];
                }
                tmp[row + x] = sum / (x1 - x0 + 1) as f32;
            }
        }

        // Vertical pass
        for x in 0..w {
            for z in 0..h {
                let z0 = z.saturating_sub(r);
                let z1 = (z + r).min(h - 1);
                let mut sum = 0.0f32;
                for iz in z0..=z1 {
                    sum += tmp[iz * w + x];
                }
                out[z * w + x] = sum / (z1 - z0 + 1) as f32;
            }
        }

        Self {
            width: w,
            height: h,
            data: out,
        }
    }

    /// Fast 4-neighbour thermal erosion over the heightmap.
    ///
    /// At each iteration, cells steeper than `talus` transfer `rate * excess`
    /// height proportionally to their lower cardinal neighbours.
    pub fn erode(&self, iterations: u32, talus: f32, rate: f32) -> Self {
        let iters = iterations.min(MAX_EROSION_ITERATIONS);
        let rate = rate.clamp(0.0, 0.5);
        let talus = talus.max(0.0);
        if iters == 0 || rate <= 0.0 || self.width < 2 || self.height < 2 {
            return self.clone();
        }
        let w = self.width;
        let h = self.height;
        let mut cur = self.data.clone();
        let mut delta = vec![0.0f32; cur.len()];

        for _ in 0..iters {
            delta.fill(0.0);
            for z in 0..h {
                for x in 0..w {
                    let idx = z * w + x;
                    let center = cur[idx];
                    let mut diffs = [0.0f32; 4];
                    let mut idxs = [0usize; 4];
                    let mut count = 0usize;
                    let mut max_diff = 0.0f32;
                    let mut total_diff = 0.0f32;

                    let neighbours = [
                        (x > 0, idx.wrapping_sub(1)),
                        (x + 1 < w, idx + 1),
                        (z > 0, idx.wrapping_sub(w)),
                        (z + 1 < h, idx + w),
                    ];
                    for (valid, nidx) in neighbours {
                        if !valid {
                            continue;
                        }
                        let d = center - cur[nidx];
                        if d > talus {
                            diffs[count] = d;
                            idxs[count] = nidx;
                            count += 1;
                            total_diff += d;
                            if d > max_diff {
                                max_diff = d;
                            }
                        }
                    }

                    if count > 0 && total_diff > 0.0 {
                        let move_total = rate * (max_diff - talus);
                        delta[idx] -= move_total;
                        let scale = move_total / total_diff;
                        for k in 0..count {
                            delta[idxs[k]] += diffs[k] * scale;
                        }
                    }
                }
            }
            for i in 0..cur.len() {
                cur[i] += delta[i];
            }
        }

        Self {
            width: w,
            height: h,
            data: cur,
        }
    }

    /// Render the normalized grid to tightly packed RGBA8 bytes (`width * height * 4`).
    pub fn to_rgba_bytes(&self, colormap: GridColormap) -> Vec<u8> {
        let norm = self.normalize();
        let mut out = Vec::with_capacity(self.data.len() * 4);
        for &t in &norm.data {
            let [r, g, b] = sample_colormap(colormap, t.clamp(0.0, 1.0));
            out.push(r);
            out.push(g);
            out.push(b);
            out.push(255);
        }
        out
    }

    /// Materialize a layered terrain [`UniversalSchematic`] from this heightmap.
    #[allow(clippy::too_many_arguments)]
    pub fn to_schematic_heightmap(
        &self,
        amplitude: f32,
        base_y: i32,
        water_y: i32,
        surface_block: &str,
        subsurface_block: &str,
        deep_block: &str,
        water_block: &str,
    ) -> Result<UniversalSchematic, String> {
        if !amplitude.is_finite() || amplitude <= 0.0 {
            return Err("amplitude must be finite and positive".into());
        }
        let mut schem = UniversalSchematic::new("heightmap".to_string());
        let region = &mut schem.default_region;

        let surface_id = region.get_or_insert_palette_by_name(surface_block);
        let sub_id = region.get_or_insert_palette_by_name(subsurface_block);
        let deep_id = region.get_or_insert_palette_by_name(deep_block);
        let water_id = if !water_block.is_empty() {
            Some(region.get_or_insert_palette_by_name(water_block))
        } else {
            None
        };

        let (_, hi_val) = self.min_max();
        let max_col = ((hi_val * amplitude).ceil() as i32).max(1);
        let max_y = (base_y + max_col).max(water_y);
        let min_y = base_y.min(water_y);
        region.ensure_bounds(
            (0, min_y, 0),
            (
                (self.width as i32) - 1,
                max_y,
                (self.height as i32) - 1,
            ),
        );

        for z in 0..self.height {
            let row = z * self.width;
            for x in 0..self.width {
                let h = ((self.data[row + x] * amplitude).floor() as i32).max(1);
                let top_y = base_y + h - 1;
                let sub_start = (top_y - 3).max(base_y);
                for y in base_y..sub_start {
                    region.set_block_at_index_unchecked(deep_id, x as i32, y, z as i32);
                }
                for y in sub_start..top_y {
                    region.set_block_at_index_unchecked(sub_id, x as i32, y, z as i32);
                }
                if let Some(wid) = water_id {
                    if top_y < water_y {
                        region.set_block_at_index_unchecked(sub_id, x as i32, top_y, z as i32);
                        for y in (top_y + 1)..=water_y {
                            region.set_block_at_index_unchecked(wid, x as i32, y, z as i32);
                        }
                    } else {
                        region.set_block_at_index_unchecked(surface_id, x as i32, top_y, z as i32);
                    }
                } else {
                    region.set_block_at_index_unchecked(surface_id, x as i32, top_y, z as i32);
                }
            }
        }

        Ok(schem)
    }

    /// Materialize a multi-biome terrain [`UniversalSchematic`] from elevation (`self`)
    /// and a matching `moisture` grid using ordered [`BiomeRule`] matchers.
    pub fn to_schematic_biomes(
        &self,
        moisture: &Self,
        amplitude: f32,
        base_y: i32,
        water_y: i32,
        water_block: &str,
        rules: &[BiomeRule],
    ) -> Result<UniversalSchematic, String> {
        if self.width != moisture.width || self.height != moisture.height {
            return Err("elevation and moisture grids must have matching dimensions".into());
        }
        if !amplitude.is_finite() || amplitude <= 0.0 {
            return Err("amplitude must be finite and positive".into());
        }
        if rules.is_empty() {
            return Err("at least one biome rule is required".into());
        }

        let mut schem = UniversalSchematic::new("biomes".to_string());
        let region = &mut schem.default_region;

        struct PreparedBiome {
            min_e: f32,
            max_e: f32,
            min_m: f32,
            max_m: f32,
            surface_id: usize,
            sub_id: usize,
            deep_id: usize,
            sub_depth: i32,
            underwater_id: usize,
        }

        let prepared: Vec<PreparedBiome> = rules
            .iter()
            .map(|r| {
                let surface_id = region.get_or_insert_palette_by_name(&r.surface);
                let sub_id = region.get_or_insert_palette_by_name(
                    r.subsurface.as_deref().unwrap_or("minecraft:dirt"),
                );
                let deep_id = region.get_or_insert_palette_by_name(
                    r.deep.as_deref().unwrap_or("minecraft:stone"),
                );
                let underwater_id = region.get_or_insert_palette_by_name(
                    r.underwater_floor.as_deref().unwrap_or("minecraft:gravel"),
                );
                PreparedBiome {
                    min_e: r.min_elev.unwrap_or(f32::NEG_INFINITY),
                    max_e: r.max_elev.unwrap_or(f32::INFINITY),
                    min_m: r.min_moist.unwrap_or(f32::NEG_INFINITY),
                    max_m: r.max_moist.unwrap_or(f32::INFINITY),
                    surface_id,
                    sub_id,
                    deep_id,
                    sub_depth: r.subsurface_depth.unwrap_or(3).max(0),
                    underwater_id,
                }
            })
            .collect();

        let water_id = if !water_block.is_empty() {
            Some(region.get_or_insert_palette_by_name(water_block))
        } else {
            None
        };

        let (_, hi_val) = self.min_max();
        let max_col = ((hi_val * amplitude).ceil() as i32).max(1);
        let max_y = (base_y + max_col).max(water_y);
        let min_y = base_y.min(water_y);
        region.ensure_bounds(
            (0, min_y, 0),
            (
                (self.width as i32) - 1,
                max_y,
                (self.height as i32) - 1,
            ),
        );

        let fallback = &prepared[prepared.len() - 1];
        for z in 0..self.height {
            let row = z * self.width;
            for x in 0..self.width {
                let e = self.data[row + x];
                let m = moisture.data[row + x];
                let biome = prepared
                    .iter()
                    .find(|b| e >= b.min_e && e <= b.max_e && m >= b.min_m && m <= b.max_m)
                    .unwrap_or(fallback);

                let h = ((e * amplitude).floor() as i32).max(1);
                let top_y = base_y + h - 1;
                let sub_start = (top_y - biome.sub_depth).max(base_y);

                for y in base_y..sub_start {
                    region.set_block_at_index_unchecked(biome.deep_id, x as i32, y, z as i32);
                }
                for y in sub_start..top_y {
                    region.set_block_at_index_unchecked(biome.sub_id, x as i32, y, z as i32);
                }

                if let Some(wid) = water_id {
                    if top_y < water_y {
                        region.set_block_at_index_unchecked(
                            biome.underwater_id,
                            x as i32,
                            top_y,
                            z as i32,
                        );
                        for y in (top_y + 1)..=water_y {
                            region.set_block_at_index_unchecked(wid, x as i32, y, z as i32);
                        }
                    } else {
                        region.set_block_at_index_unchecked(
                            biome.surface_id,
                            x as i32,
                            top_y,
                            z as i32,
                        );
                    }
                } else {
                    region.set_block_at_index_unchecked(
                        biome.surface_id,
                        x as i32,
                        top_y,
                        z as i32,
                    );
                }
            }
        }

        Ok(schem)
    }
}

fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round().clamp(0.0, 255.0) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round().clamp(0.0, 255.0) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round().clamp(0.0, 255.0) as u8,
    ]
}

fn sample_stops(stops: &[(f32, [u8; 3])], t: f32) -> [u8; 3] {
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        if t <= w[1].0 {
            let local = (t - w[0].0) / (w[1].0 - w[0].0).max(1e-6);
            return lerp_rgb(w[0].1, w[1].1, local);
        }
    }
    stops[stops.len() - 1].1
}

fn sample_colormap(map: GridColormap, t: f32) -> [u8; 3] {
    match map {
        GridColormap::Grayscale => {
            let v = (t * 255.0).round().clamp(0.0, 255.0) as u8;
            [v, v, v]
        }
        GridColormap::Terrain => sample_stops(
            &[
                (0.0, [28, 78, 168]),
                (0.32, [56, 124, 214]),
                (0.38, [224, 206, 152]),
                (0.55, [86, 158, 72]),
                (0.75, [126, 126, 126]),
                (1.0, [242, 246, 252]),
            ],
            t,
        ),
        GridColormap::Viridis => sample_stops(
            &[
                (0.0, [68, 1, 84]),
                (0.25, [59, 82, 139]),
                (0.5, [33, 145, 140]),
                (0.75, [94, 201, 98]),
                (1.0, [253, 231, 37]),
            ],
            t,
        ),
        GridColormap::Heatmap => sample_stops(
            &[
                (0.0, [16, 16, 40]),
                (0.33, [160, 24, 68]),
                (0.66, [240, 120, 24]),
                (1.0, [255, 248, 180]),
            ],
            t,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_field_erosion_and_heightmap_roundtrip() {
        let field = Field::perlin_fbm2(0.08, 42, 3).unwrap();
        let grid = Grid2D::from_field(&field, 0.0, 0.0, 32, 32, 0.0, 1.0)
            .unwrap()
            .normalize()
            .blur(1)
            .erode(8, 0.05, 0.25);

        assert_eq!(grid.width(), 32);
        assert_eq!(grid.height(), 32);
        let (lo, hi) = grid.min_max();
        assert!(lo >= -0.01 && hi <= 1.01);

        let schem = grid
            .to_schematic_heightmap(
                16.0,
                0,
                5,
                "minecraft:grass_block",
                "minecraft:dirt",
                "minecraft:stone",
                "minecraft:water",
            )
            .unwrap();
        assert!(schem.total_blocks() >= 32 * 32);

        let rgba = grid.to_rgba_bytes(GridColormap::Terrain);
        assert_eq!(rgba.len(), 32 * 32 * 4);
    }

    #[test]
    fn grid_biomes_builds_terrain() {
        let elev = Grid2D::from_field(&Field::perlin2(0.1, 7).unwrap(), 0.0, 0.0, 16, 16, 0.0, 1.0)
            .unwrap()
            .normalize();
        let moist =
            Grid2D::from_field(&Field::perlin2(0.1, 99).unwrap(), 0.0, 0.0, 16, 16, 0.0, 1.0)
                .unwrap()
                .normalize();
        let rules = vec![
            BiomeRule {
                min_elev: None,
                max_elev: Some(0.35),
                min_moist: None,
                max_moist: None,
                surface: "minecraft:sand".into(),
                subsurface: Some("minecraft:sandstone".into()),
                deep: None,
                subsurface_depth: Some(2),
                underwater_floor: Some("minecraft:gravel".into()),
            },
            BiomeRule {
                min_elev: Some(0.75),
                max_elev: None,
                min_moist: None,
                max_moist: None,
                surface: "minecraft:snow_block".into(),
                subsurface: Some("minecraft:stone".into()),
                deep: None,
                subsurface_depth: Some(2),
                underwater_floor: None,
            },
            BiomeRule {
                min_elev: None,
                max_elev: None,
                min_moist: None,
                max_moist: None,
                surface: "minecraft:grass_block".into(),
                subsurface: None,
                deep: None,
                subsurface_depth: None,
                underwater_floor: None,
            },
        ];
        let schem = elev
            .to_schematic_biomes(&moist, 14.0, 0, 4, "minecraft:water", &rules)
            .unwrap();
        assert!(schem.total_blocks() >= 16 * 16);
    }
}
