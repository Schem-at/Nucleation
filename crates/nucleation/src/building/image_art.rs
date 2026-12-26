//! Fast Rust RGBA image-to-schematic quantization using [`BlockPalette`].
//!
//! Supports nearest-Oklab matching, 4×4 Bayer ordered dithering, and
//! Floyd-Steinberg error diffusion in one zero-FFI-loop pass.

use crate::blockpedia::ExtendedColorData;
use crate::building::BlockPalette;
use crate::UniversalSchematic;

/// Maximum pixels allowed per image quantization call (`2048 * 2048`).
pub const MAX_IMAGE_PIXELS: usize = 4_194_304;

/// Dithering algorithm applied when quantizing pixels to a [`BlockPalette`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageDither {
    None,
    Bayer4,
    FloydSteinberg,
}

/// Spatial orientation of the generated pixel-art schematic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageOrientation {
    /// Upright wall on the X/Y plane (pixel `(x, y)` → `(x, height - 1 - y, 0)`).
    WallXy,
    /// Upright wall on the Z/Y plane (pixel `(x, y)` → `(0, height - 1 - y, x)`).
    WallZy,
    /// Flat floor/map art on the X/Z plane (pixel `(x, y)` → `(x, 0, y)`).
    FloorXz,
}

/// Quantize a tightly packed `RGBA8` image (`width * height * 4` bytes) into a
/// [`UniversalSchematic`] using `palette`.
///
/// Pixels with `alpha < alpha_threshold` are left empty (not placed).
pub fn quantize_rgba_to_schematic(
    palette: &BlockPalette,
    rgba: &[u8],
    width: usize,
    height: usize,
    orientation: ImageOrientation,
    dither: ImageDither,
    alpha_threshold: u8,
) -> Result<UniversalSchematic, String> {
    if width == 0 || height == 0 {
        return Err("image dimensions must be non-zero".into());
    }
    let pixels = width
        .checked_mul(height)
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    if pixels > MAX_IMAGE_PIXELS {
        return Err(format!(
            "image pixel count {pixels} exceeds limit {MAX_IMAGE_PIXELS}"
        ));
    }
    let expected_bytes = pixels
        .checked_mul(4)
        .ok_or_else(|| "image byte size overflow".to_string())?;
    if rgba.len() != expected_bytes {
        return Err(format!(
            "expected {} RGBA bytes for {}x{}, got {}",
            expected_bytes,
            width,
            height,
            rgba.len()
        ));
    }
    if palette.is_empty() {
        return Err("palette is empty".into());
    }

    let mut schem = UniversalSchematic::new("image".to_string());
    let region = &mut schem.default_region;

    // Pre-insert all palette block ids into the schematic region palette once
    // and collect their measured RGB colors for fast direct indexing.
    let entries: Vec<([u8; 3], usize)> = palette
        .entries()
        .iter()
        .map(|(color, id)| (color.rgb, region.get_or_insert_palette_by_name(id)))
        .collect();
    let closest = |target| entries[palette.nearest_oklab(target).unwrap_or(0)];

    let (max_x, max_y, max_z) = match orientation {
        ImageOrientation::WallXy => ((width as i32) - 1, (height as i32) - 1, 0),
        ImageOrientation::WallZy => (0, (height as i32) - 1, (width as i32) - 1),
        ImageOrientation::FloorXz => ((width as i32) - 1, 0, (height as i32) - 1),
    };
    region.ensure_bounds((0, 0, 0), (max_x, max_y, max_z));

    let map_coords = |px: usize, py: usize| -> (i32, i32, i32) {
        match orientation {
            ImageOrientation::WallXy => (px as i32, (height - 1 - py) as i32, 0),
            ImageOrientation::WallZy => (0, (height - 1 - py) as i32, px as i32),
            ImageOrientation::FloorXz => (px as i32, 0, py as i32),
        }
    };

    match dither {
        ImageDither::None => {
            for py in 0..height {
                let row = py * width;
                for px in 0..width {
                    let off = (row + px) * 4;
                    if rgba[off + 3] < alpha_threshold {
                        continue;
                    }
                    let target = ExtendedColorData::oklab_from_rgb(rgba[off], rgba[off + 1], rgba[off + 2]);
                    let best = closest(target);
                    let (x, y, z) = map_coords(px, py);
                    region.set_block_at_index_unchecked(best.1, x, y, z);
                }
            }
        }
        ImageDither::Bayer4 => {
            const BAYER4: [f32; 16] = [
                0.0 / 16.0, 8.0 / 16.0, 2.0 / 16.0, 10.0 / 16.0,
                12.0 / 16.0, 4.0 / 16.0, 14.0 / 16.0, 6.0 / 16.0,
                3.0 / 16.0, 11.0 / 16.0, 1.0 / 16.0, 9.0 / 16.0,
                15.0 / 16.0, 7.0 / 16.0, 13.0 / 16.0, 5.0 / 16.0,
            ];
            for py in 0..height {
                let row = py * width;
                for px in 0..width {
                    let off = (row + px) * 4;
                    if rgba[off + 3] < alpha_threshold {
                        continue;
                    }
                    let target = ExtendedColorData::oklab_from_rgb(rgba[off], rgba[off + 1], rgba[off + 2]);
                    let (first, second) = palette
                        .find_closest_two(target)
                        .unwrap_or(((0, 0.0), None));
                    let chosen = match second {
                        Some((second_idx, second_dist)) => {
                            let total = first.1 + second_dist;
                            let threshold = BAYER4[((py & 3) << 2) | (px & 3)];
                            if total > 1e-6 && first.1 / total > threshold {
                                second_idx
                            } else {
                                first.0
                            }
                        }
                        None => first.0,
                    };
                    let chosen = entries[chosen].1;
                    let (x, y, z) = map_coords(px, py);
                    region.set_block_at_index_unchecked(chosen, x, y, z);
                }
            }
        }
        ImageDither::FloydSteinberg => {
            // Two-row error buffer `[r, g, b]` for current row and next row.
            let mut cur_err = vec![[0.0f32; 3]; width];
            let mut nxt_err = vec![[0.0f32; 3]; width];

            for py in 0..height {
                let row = py * width;
                for px in 0..width {
                    let off = (row + px) * 4;
                    if rgba[off + 3] < alpha_threshold {
                        continue;
                    }
                    let r = (rgba[off] as f32 + cur_err[px][0]).clamp(0.0, 255.0);
                    let g = (rgba[off + 1] as f32 + cur_err[px][1]).clamp(0.0, 255.0);
                    let b = (rgba[off + 2] as f32 + cur_err[px][2]).clamp(0.0, 255.0);

                    let target = ExtendedColorData::oklab_from_rgb(
                        r.round() as u8,
                        g.round() as u8,
                        b.round() as u8,
                    );
                    let (chosen_rgb, chosen_idx) = closest(target);
                    let (x, y, z) = map_coords(px, py);
                    region.set_block_at_index_unchecked(chosen_idx, x, y, z);

                    // Propagate quantized RGB residual with classic 7/16, 3/16, 5/16, 1/16 weights.
                    let er = r - chosen_rgb[0] as f32;
                    let eg = g - chosen_rgb[1] as f32;
                    let eb = b - chosen_rgb[2] as f32;

                    if px + 1 < width {
                        cur_err[px + 1][0] += er * (7.0 / 16.0);
                        cur_err[px + 1][1] += eg * (7.0 / 16.0);
                        cur_err[px + 1][2] += eb * (7.0 / 16.0);
                    }
                    if py + 1 < height {
                        if px > 0 {
                            nxt_err[px - 1][0] += er * (3.0 / 16.0);
                            nxt_err[px - 1][1] += eg * (3.0 / 16.0);
                            nxt_err[px - 1][2] += eb * (3.0 / 16.0);
                        }
                        nxt_err[px][0] += er * (5.0 / 16.0);
                        nxt_err[px][1] += eg * (5.0 / 16.0);
                        nxt_err[px][2] += eb * (5.0 / 16.0);
                        if px + 1 < width {
                            nxt_err[px + 1][0] += er * (1.0 / 16.0);
                            nxt_err[px + 1][1] += eg * (1.0 / 16.0);
                            nxt_err[px + 1][2] += eb * (1.0 / 16.0);
                        }
                    }
                }
                std::mem::swap(&mut cur_err, &mut nxt_err);
                nxt_err.fill([0.0; 3]);
            }
        }
    }

    Ok(schem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantizes_rgba_in_all_orientations_and_dithers() {
        let palette = BlockPalette::from_block_ids([
            "minecraft:white_concrete",
            "minecraft:black_concrete",
            "minecraft:red_concrete",
            "minecraft:blue_concrete",
        ]);
        // 4x2 gradient image with one transparent pixel
        let mut rgba = Vec::with_capacity(4 * 2 * 4);
        for py in 0..2 {
            for px in 0..4 {
                let alpha = if px == 0 && py == 0 { 0 } else { 255 };
                rgba.extend_from_slice(&[(px * 80) as u8, (py * 180) as u8, 200, alpha]);
            }
        }
        for dither in [ImageDither::None, ImageDither::Bayer4, ImageDither::FloydSteinberg] {
            let wall = quantize_rgba_to_schematic(
                &palette,
                &rgba,
                4,
                2,
                ImageOrientation::WallXy,
                dither,
                128,
            )
            .unwrap();
            assert_eq!(wall.total_blocks(), 7);
            assert!(
                wall.get_block(0, 1, 0)
                    .is_none_or(|b| b.name == "minecraft:air")
            ); // transparent pixel skipped
        }
        let floor = quantize_rgba_to_schematic(
            &palette,
            &rgba,
            4,
            2,
            ImageOrientation::FloorXz,
            ImageDither::FloydSteinberg,
            128,
        )
        .unwrap();
        assert_eq!(floor.total_blocks(), 7);
    }
}
