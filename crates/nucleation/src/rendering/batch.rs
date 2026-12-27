//! Splits mesh layers that do not fit in one GPU buffer into draw batches.

use crate::meshing::MeshLayer;

/// Largest vertex or index buffer uploaded for one draw, unless the device
/// allows even less. wgpu's default `max_buffer_size` is 256 MiB.
const MAX_BATCH_BYTES: u64 = 128 * 1024 * 1024;

/// How much geometry one draw batch may hold.
#[derive(Clone, Copy, Debug)]
pub(super) struct BatchLimits {
    vertices: usize,
    indices: usize,
}

impl BatchLimits {
    pub(super) fn for_device(limits: &wgpu::Limits) -> Self {
        Self::from_bytes(limits.max_buffer_size.min(MAX_BATCH_BYTES))
    }

    fn from_bytes(bytes: u64) -> Self {
        // Colours (RGBA f32) are the widest vertex attribute.
        let vertices = bytes / std::mem::size_of::<[f32; 4]>() as u64;
        let indices = bytes / std::mem::size_of::<u32>() as u64;
        // Always leave room for one whole triangle, and never cut through one.
        Self {
            vertices: vertices.max(3) as usize,
            indices: (indices - indices % 3).max(3) as usize,
        }
    }

    fn fits(&self, layer: &MeshLayer) -> bool {
        layer.positions.len() <= self.vertices && layer.indices.len() <= self.indices
    }
}

/// Pass `layer` to `upload` in pieces that respect `limits`.
///
/// Triangles keep their order across the pieces, so drawing the pieces in turn
/// blends transparent geometry exactly as one draw would. A layer that fits is
/// passed through uncopied; otherwise only one piece is in memory at a time.
pub(super) fn for_each_batch(
    layer: &MeshLayer,
    limits: BatchLimits,
    mut upload: impl FnMut(&MeshLayer),
) {
    if layer.is_empty() {
        return;
    }
    if limits.fits(layer) {
        upload(layer);
        return;
    }

    const UNUSED: u32 = u32::MAX;
    // Index in the current batch of each vertex of `layer`.
    let mut remap = vec![UNUSED; layer.positions.len()];
    // Inverse of `remap`: the source of each vertex of the current batch.
    let mut sources: Vec<u32> = Vec::new();
    let mut batch = MeshLayer::new();

    for triangle in layer.indices.as_chunks::<3>().0 {
        if sources.len() + 3 > limits.vertices || batch.indices.len() + 3 > limits.indices {
            upload(&batch);
            for &source in &sources {
                remap[source as usize] = UNUSED;
            }
            sources.clear();
            batch.positions.clear();
            batch.normals.clear();
            batch.uvs.clear();
            batch.colors.clear();
            batch.indices.clear();
        }
        for &source in triangle {
            let i = source as usize;
            if remap[i] == UNUSED {
                remap[i] = sources.len() as u32;
                sources.push(source);
                batch.positions.push(layer.positions[i]);
                batch.normals.push(layer.normals[i]);
                batch.uvs.push(layer.uvs[i]);
                batch.colors.push(layer.colors[i]);
            }
            batch.indices.push(remap[i]);
        }
    }
    if !batch.indices.is_empty() {
        upload(&batch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` quads of four vertices and two triangles, every vertex distinct.
    fn quads(n: u32) -> MeshLayer {
        let mut layer = MeshLayer::new();
        for v in 0..n * 4 {
            let f = v as f32;
            layer.positions.push([f, f + 0.25, f + 0.5]);
            layer.normals.push([f, 0.0, 1.0]);
            layer.uvs.push([f, -f]);
            layer.colors.push([f, 1.0, 0.5, 0.25]);
        }
        for q in 0..n {
            layer
                .indices
                .extend([0, 1, 2, 0, 2, 3].map(|corner| q * 4 + corner));
        }
        layer
    }

    type Corner = ([f32; 3], [f32; 3], [f32; 2], [f32; 4]);

    /// What the GPU sees: the attributes of every triangle corner, in order.
    fn corners(layer: &MeshLayer) -> Vec<Corner> {
        let corner = |&i: &u32| {
            let i = i as usize;
            (
                layer.positions[i],
                layer.normals[i],
                layer.uvs[i],
                layer.colors[i],
            )
        };
        layer.indices.iter().map(corner).collect()
    }

    fn split(layer: &MeshLayer, limits: BatchLimits) -> Vec<MeshLayer> {
        let mut batches = Vec::new();
        for_each_batch(layer, limits, |batch| batches.push(batch.clone()));
        batches
    }

    fn assert_split_is_lossless(layer: &MeshLayer, bytes: u64) -> usize {
        let batches = split(layer, BatchLimits::from_bytes(bytes));
        for batch in &batches {
            for buffer in [
                batch.positions_bytes(),
                batch.normals_bytes(),
                batch.uvs_bytes(),
                batch.colors_bytes(),
                batch.indices_bytes(),
            ] {
                assert!(!buffer.is_empty() && buffer.len() as u64 <= bytes);
            }
        }
        let drawn: Vec<Corner> = batches.iter().flat_map(corners).collect();
        assert_eq!(drawn, corners(layer));
        batches.len()
    }

    #[test]
    fn oversized_layers_split_into_bounded_batches_that_draw_the_same_triangles() {
        let layer = quads(100);
        // 6400 bytes of colours, 2400 of indices.
        assert_eq!(assert_split_is_lossless(&layer, 6400), 1);
        assert!(assert_split_is_lossless(&layer, 6399) > 1);
        assert!(assert_split_is_lossless(&layer, 1000) >= 7);
        // The smallest useful batch: a single triangle.
        assert_eq!(assert_split_is_lossless(&layer, 48), 200);
    }

    #[test]
    fn triangles_spanning_the_whole_vertex_range_still_split() {
        let mut layer = quads(100);
        layer.indices = (0..200).flat_map(|i| [i, 399 - i, (i * 7) % 400]).collect();
        assert!(assert_split_is_lossless(&layer, 1000) > 1);
    }

    #[test]
    fn index_heavy_layers_split_on_the_index_limit() {
        let mut layer = quads(1);
        layer.indices = [0, 1, 2, 0, 2, 3].repeat(100);
        assert_eq!(assert_split_is_lossless(&layer, 240), 10);
    }

    #[test]
    fn empty_layers_upload_nothing() {
        assert!(split(&MeshLayer::new(), BatchLimits::from_bytes(1024)).is_empty());
    }

    #[test]
    fn batches_stay_within_the_device_and_the_cap() {
        let vertices = |max_buffer_size| {
            BatchLimits::for_device(&wgpu::Limits {
                max_buffer_size,
                ..Default::default()
            })
            .vertices as u64
        };
        assert_eq!(vertices(1 << 40) * 16, MAX_BATCH_BYTES);
        assert_eq!(vertices(1 << 20) * 16, 1 << 20);
    }
}
