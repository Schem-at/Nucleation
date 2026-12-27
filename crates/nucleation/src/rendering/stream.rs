//! Renders a still of a large schematic without ever holding its whole mesh.
//!
//! Chunks come from [`CompactChunkStream`] and collect in a [`Slab`]. A full
//! slab is uploaded, drawn on top of the frame so far, and freed before more is
//! meshed; the depth buffer makes the order of opaque chunks irrelevant. Only
//! transparent geometry is kept until the end, because it must blend over
//! everything else, far chunks first.

use std::ops::Range;

use wgpu::util::DeviceExt;

use super::camera::CameraConfig;
use super::gpu::{DrawUniforms, FrameUniforms, SHADER_SRC};
use super::{GpuRenderer, RenderConfig, RenderError};
use crate::meshing::{
    CompactBatch, CompactChunkMesh, CompactChunkStream, CompactVertex, MeshConfig,
    ResourcePackSource,
};
use crate::UniversalSchematic;

/// Vertex bytes collected before a slab is drawn.
const SLAB_VERTEX_BYTES: usize = 32 * 1024 * 1024;

type Bounds = ([f32; 3], [f32; 3]);

pub(super) fn render_streamed(
    schematic: &UniversalSchematic,
    pack: &ResourcePackSource,
    mesh_config: &MeshConfig,
    config: &RenderConfig,
) -> Result<Vec<u8>, RenderError> {
    render_in_slabs(schematic, pack, mesh_config, config, SLAB_VERTEX_BYTES)
}

fn render_in_slabs(
    schematic: &UniversalSchematic,
    pack: &ResourcePackSource,
    mesh_config: &MeshConfig,
    config: &RenderConfig,
    slab_bytes: usize,
) -> Result<Vec<u8>, RenderError> {
    let failed = |e: crate::meshing::MeshError| RenderError::RenderFailed(e.to_string());
    let bounds = mesh_bounds(schematic)
        .ok_or_else(|| RenderError::RenderFailed("No blocks to mesh".into()))?;
    let mut stream = schematic
        .stream_compact_chunks(pack, mesh_config, 1)
        .map_err(failed)?;

    let mut renderer =
        pollster::block_on(GpuRenderer::new(&[], config.width, config.height, None))?;
    renderer.set_bounds(bounds);
    renderer.set_grid(config.grid);

    let mut frame = StreamedFrame::begin(&renderer, &mut stream, config.to_camera(), slab_bytes)?;
    for chunk in stream {
        frame.add(&chunk.map_err(failed)?);
    }
    frame.finish()
}

/// The bounds [`UniversalSchematic::to_mesh`] reports, so that streaming does
/// not change the camera's framing.
fn mesh_bounds(schematic: &UniversalSchematic) -> Option<Bounds> {
    let mut boxes = Vec::new();
    for region in schematic.regions_by_name() {
        if let Some(b) = region.get_tight_bounds() {
            boxes.push((b.min, b.max));
        }
        for entity in &region.entities {
            let (x, y, z) = entity.position;
            let cell = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
            boxes.push((cell, cell));
        }
    }
    boxes
        .into_iter()
        .map(|(min, max)| {
            (
                [min.0, min.1, min.2].map(|v| v as f32),
                [max.0, max.1, max.2].map(|v| v as f32 + 1.0),
            )
        })
        .reduce(|a, b| {
            (
                std::array::from_fn(|i| a.0[i].min(b.0[i])),
                std::array::from_fn(|i| a.1[i].max(b.1[i])),
            )
        })
}

/// One [`CompactBatch`] inside a slab.
struct BatchDraw {
    indices: Range<u32>,
    base_vertex: i32,
    /// Index into the slab's chunk origins.
    chunk: u32,
}

/// Geometry of several chunks, uploaded together.
#[derive(Default)]
struct Slab {
    vertices: Vec<CompactVertex>,
    indices: Vec<u16>,
    /// World origin and position scale of each chunk.
    chunks: Vec<[f32; 4]>,
}

impl Slab {
    fn push_chunk(&mut self, chunk: &CompactChunkMesh) {
        let [x, y, z] = chunk.origin;
        self.chunks.push([x, y, z, chunk.pos_scale]);
    }

    /// Append batches of the chunk pushed last.
    fn push_batches(&mut self, batches: &[CompactBatch], draws: &mut Vec<BatchDraw>) {
        for batch in batches {
            let start = self.indices.len() as u32;
            draws.push(BatchDraw {
                indices: start..start + batch.indices.len() as u32,
                base_vertex: self.vertices.len() as i32,
                chunk: self.chunks.len() as u32 - 1,
            });
            self.vertices.extend_from_slice(&batch.vertices);
            self.indices.extend_from_slice(&batch.indices);
        }
    }

    fn vertex_bytes(&self) -> usize {
        std::mem::size_of_val(self.vertices.as_slice())
    }

    /// Upload the slab, leaving it empty but with its memory reserved.
    fn upload(&mut self, device: &wgpu::Device) -> SlabBuffers {
        let buffer = |label, contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let vertex = wgpu::BufferUsages::VERTEX;
        let buffers = SlabBuffers {
            vertices: buffer("slab_vertices", bytemuck::cast_slice(&self.vertices), vertex),
            indices: buffer(
                "slab_indices",
                bytemuck::cast_slice(&self.indices),
                wgpu::BufferUsages::INDEX,
            ),
            chunks: buffer("slab_chunks", bytemuck::cast_slice(&self.chunks), vertex),
        };
        self.vertices.clear();
        self.indices.clear();
        self.chunks.clear();
        buffers
    }
}

struct SlabBuffers {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    chunks: wgpu::Buffer,
}

impl SlabBuffers {
    fn bind(&self, pass: &mut wgpu::RenderPass) {
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_vertex_buffer(1, self.chunks.slice(..));
        pass.set_index_buffer(self.indices.slice(..), wgpu::IndexFormat::Uint16);
    }
}

fn draw_batch(pass: &mut wgpu::RenderPass, draw: &BatchDraw) {
    pass.draw_indexed(
        draw.indices.clone(),
        draw.base_vertex,
        draw.chunk..draw.chunk + 1,
    );
}

/// A transparent batch waiting for the end of the frame.
struct DeferredDraw {
    slab: usize,
    /// Depth of the chunk's centre; larger is farther.
    depth: f32,
    draw: BatchDraw,
}

struct StreamedFrame<'r> {
    renderer: &'r GpuRenderer,
    target: &'r wgpu::TextureView,
    camera: CameraConfig,
    uniforms: FrameUniforms,
    pipelines: Pipelines,
    /// Vertex bytes at which a slab is full.
    slab_bytes: usize,
    /// Whether a pass has cleared the targets yet.
    started: bool,

    solid: Slab,
    opaque: Vec<BatchDraw>,
    cutout: Vec<BatchDraw>,

    transparent: Slab,
    transparent_slabs: Vec<SlabBuffers>,
    deferred: Vec<DeferredDraw>,
}

impl<'r> StreamedFrame<'r> {
    fn begin(
        renderer: &'r GpuRenderer,
        stream: &mut CompactChunkStream,
        camera: CameraConfig,
        slab_bytes: usize,
    ) -> Result<Self, RenderError> {
        Ok(Self {
            slab_bytes,
            target: renderer.headless_view()?,
            uniforms: renderer.frame_uniforms(&camera, renderer.width, renderer.height),
            pipelines: Pipelines::new(renderer, stream)?,
            renderer,
            camera,
            started: false,
            solid: Slab::default(),
            opaque: Vec::new(),
            cutout: Vec::new(),
            transparent: Slab::default(),
            transparent_slabs: Vec::new(),
            deferred: Vec::new(),
        })
    }

    fn add(&mut self, chunk: &CompactChunkMesh) {
        if !chunk.opaque.is_empty() || !chunk.cutout.is_empty() {
            self.solid.push_chunk(chunk);
            self.solid.push_batches(&chunk.opaque, &mut self.opaque);
            self.solid.push_batches(&chunk.cutout, &mut self.cutout);
            if self.solid.vertex_bytes() >= self.slab_bytes {
                self.draw_solid();
            }
        }
        if !chunk.transparent.is_empty() {
            let depth = self.depth_of(chunk);
            let slab = self.transparent_slabs.len();
            let mut draws = Vec::new();
            self.transparent.push_chunk(chunk);
            self.transparent.push_batches(&chunk.transparent, &mut draws);
            self.deferred
                .extend(draws.into_iter().map(|draw| DeferredDraw { slab, depth, draw }));
            if self.transparent.vertex_bytes() >= self.slab_bytes {
                self.keep_transparent();
            }
        }
    }

    /// Normalized device depth of the chunk's centre.
    fn depth_of(&self, chunk: &CompactChunkMesh) -> f32 {
        let centre: [f32; 3] =
            std::array::from_fn(|i| (chunk.bounds_min[i] + chunk.bounds_max[i]) * 0.5);
        let m = &self.uniforms.view_proj;
        let row = |r: usize| {
            m[0][r] * centre[0] + m[1][r] * centre[1] + m[2][r] * centre[2] + m[3][r]
        };
        row(2) / row(3)
    }

    /// Draw the collected opaque and cutout geometry, then free it.
    fn draw_solid(&mut self) {
        let slab = (!self.solid.chunks.is_empty())
            .then(|| self.solid.upload(&self.renderer.device));
        let mut encoder = self.renderer.device.create_command_encoder(&Default::default());
        let mut pass = self.renderer.begin_pass(
            &mut encoder,
            self.target,
            &self.renderer.depth_view,
            &self.camera,
            &self.uniforms,
            !std::mem::replace(&mut self.started, true),
        );
        if let Some(slab) = &slab {
            self.pipelines.bind(&mut pass, self.renderer);
            slab.bind(&mut pass);
            for (pipeline, uniforms, draws) in [
                (&self.pipelines.opaque, &self.uniforms.opaque, &self.opaque),
                (&self.pipelines.cutout, &self.uniforms.cutout, &self.cutout),
            ] {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, uniforms, &[]);
                for draw in draws {
                    draw_batch(&mut pass, draw);
                }
            }
        }
        drop(pass);
        self.opaque.clear();
        self.cutout.clear();
        drop(slab);
        self.submit(Some(encoder.finish()));
    }

    /// Upload the collected transparent geometry and keep it for the end.
    fn keep_transparent(&mut self) {
        let slab = self.transparent.upload(&self.renderer.device);
        self.transparent_slabs.push(slab);
        self.submit(None);
    }

    /// Submit and wait: wgpu frees dropped buffers, and the staging copies that
    /// filled them, only once the work using them is done.
    fn submit(&self, commands: Option<wgpu::CommandBuffer>) {
        self.renderer.queue.submit(commands);
        let _ = self
            .renderer
            .device
            .poll(wgpu::PollType::wait_indefinitely());
    }

    fn finish(mut self) -> Result<Vec<u8>, RenderError> {
        self.draw_solid();
        self.solid = Slab::default();
        if !self.transparent.chunks.is_empty() {
            self.keep_transparent();
        }
        self.deferred.sort_by(|a, b| b.depth.total_cmp(&a.depth));

        let lines = self.renderer.world_lines();
        let mut encoder = self.renderer.device.create_command_encoder(&Default::default());
        let mut pass = self.renderer.begin_pass(
            &mut encoder,
            self.target,
            &self.renderer.depth_view,
            &self.camera,
            &self.uniforms,
            false,
        );
        self.renderer.draw_lines(&mut pass, &self.uniforms, &lines);
        if !self.deferred.is_empty() {
            self.pipelines.bind(&mut pass, self.renderer);
            pass.set_pipeline(&self.pipelines.transparent);
            pass.set_bind_group(0, &self.uniforms.transparent, &[]);
            let mut bound = None;
            for deferred in &self.deferred {
                if bound != Some(deferred.slab) {
                    self.transparent_slabs[deferred.slab].bind(&mut pass);
                    bound = Some(deferred.slab);
                }
                draw_batch(&mut pass, &deferred.draw);
            }
        }
        drop(pass);
        self.renderer.read_target(encoder)
    }
}

/// Pipelines for [`CompactVertex`] geometry and the resources they share.
struct Pipelines {
    opaque: wgpu::RenderPipeline,
    cutout: wgpu::RenderPipeline,
    transparent: wgpu::RenderPipeline,
    atlas: wgpu::BindGroup,
    draw: wgpu::BindGroup,
}

impl Pipelines {
    fn new(renderer: &GpuRenderer, stream: &mut CompactChunkStream) -> Result<Self, RenderError> {
        let device = &renderer.device;
        let [frame_bgl, atlas_bgl, hdri_bgl] = renderer.mesh_bind_group_layouts();
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let draw_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compact_draw_bgl"),
            entries: &[
                entry(0, wgpu::ShaderStages::FRAGMENT, wgpu::BufferBindingType::Uniform),
                entry(
                    1,
                    wgpu::ShaderStages::VERTEX,
                    wgpu::BufferBindingType::Storage { read_only: true },
                ),
            ],
        });

        // The shared shading reads tint and emissive from the draw uniforms.
        let identity = DrawUniforms::from_pose(&crate::animation::Pose::IDENTITY);
        let draw_uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("compact_draw"),
            contents: bytemuck::bytes_of(&identity),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        // A binding cannot be empty, but a build of only complex blocks has no tiles.
        let mut rects = stream.tile_rects().to_vec();
        if rects.is_empty() {
            rects.push([0.0; 4]);
        }
        let tile_rects = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("tile_rects"),
            contents: bytemuck::cast_slice(&rects),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let draw = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("compact_draw_bg"),
            layout: &draw_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: draw_uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: tile_rects.as_entire_binding(),
                },
            ],
        });

        let atlas = stream
            .take_atlas()
            .ok_or_else(|| RenderError::RenderFailed("chunk stream has no atlas".into()))?;
        let atlas_texture = device.create_texture_with_data(
            &renderer.queue,
            &wgpu::TextureDescriptor {
                label: Some("stream_atlas"),
                size: wgpu::Extent3d {
                    width: atlas.width,
                    height: atlas.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &atlas.pixels,
        );
        // Default filtering is nearest, as for every other atlas.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let atlas = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stream_atlas_bg"),
            layout: &atlas_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &atlas_texture.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compact_shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SRC.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compact_pipeline_layout"),
            bind_group_layouts: &[
                Some(&frame_bgl),
                Some(&atlas_bgl),
                Some(&hdri_bgl),
                Some(&draw_bgl),
            ],
            ..Default::default()
        });
        let vertex_attributes = wgpu::vertex_attr_array![
            0 => Sint16x4, // position and tile id
            1 => Snorm8x4,
            2 => Unorm8x4,
            3 => Uint16x2,
        ];
        let chunk_attributes = wgpu::vertex_attr_array![4 => Float32x4];
        let pipeline = |label, depth_write| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_compact"),
                    buffers: &[
                        Some(wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<CompactVertex>() as u64,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &vertex_attributes,
                        }),
                        Some(wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<[f32; 4]>() as u64,
                            step_mode: wgpu::VertexStepMode::Instance,
                            attributes: &chunk_attributes,
                        }),
                    ],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_compact"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: renderer.color_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Ok(Self {
            opaque: pipeline("compact_opaque", true),
            cutout: pipeline("compact_cutout", true),
            transparent: pipeline("compact_transparent", false),
            atlas,
            draw,
        })
    }

    /// Set the bind groups that no draw changes.
    fn bind(&self, pass: &mut wgpu::RenderPass, renderer: &GpuRenderer) {
        pass.set_bind_group(1, &self.atlas, &[]);
        pass.set_bind_group(2, renderer.hdri_bind_group(), &[]);
        pass.set_bind_group(3, &self.draw, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Entity;

    /// Hills of plain cubes, slabs, glass, leaves, lit blocks and water, across
    /// several 32-block chunks and on both sides of the origin.
    fn scene() -> UniversalSchematic {
        let mut s = UniversalSchematic::new("scene".into());
        for x in -20..50i32 {
            for z in -20..50i32 {
                let h = 4 + (x.rem_euclid(17) - 8).abs() / 2 + (z.rem_euclid(23) - 11).abs() / 3;
                for y in 0..h {
                    s.set_block_str(x, y, z, "minecraft:stone");
                }
                s.set_block_str(x, h, z, "minecraft:grass_block");
                for y in h + 1..=6 {
                    s.set_block_str(x, y, z, "minecraft:water");
                }
                let extra = match (x * 7 + z * 13).rem_euclid(29) {
                    0 => "minecraft:red_stained_glass",
                    1 => "minecraft:oak_leaves",
                    2 => "minecraft:waxed_copper_bulb",
                    3 => "minecraft:redstone_wire",
                    _ => continue,
                };
                s.set_block_str(x, h + 5, z, extra);
            }
        }
        s
    }

    #[test]
    fn streaming_frames_the_same_bounds_as_the_whole_mesh() {
        let pack = ResourcePackSource::builtin_procedural();
        let mut s = scene();
        s.add_entity(Entity::new("minecraft:minecart".into(), (60.5, 9.0, -30.5)));
        let mesh = s.to_mesh(&pack, &MeshConfig::default()).unwrap();
        assert_eq!(mesh_bounds(&s), Some((mesh.bounds.min, mesh.bounds.max)));
        assert_eq!(mesh_bounds(&UniversalSchematic::new("empty".into())), None);
    }

    #[test]
    fn slabs_index_batches_by_their_own_vertices_and_chunk() {
        let batch = |n: u16| CompactBatch {
            vertices: vec![bytemuck::Zeroable::zeroed(); n as usize],
            indices: (0..n).collect(),
        };
        let chunk = |x: f32, opaque| CompactChunkMesh {
            origin: [x, 0.0, 0.0],
            pos_scale: 0.5,
            bounds_min: [0.0; 3],
            bounds_max: [1.0; 3],
            opaque,
            cutout: Vec::new(),
            transparent: Vec::new(),
        };
        let mut slab = Slab::default();
        let mut draws = Vec::new();
        for chunk in [chunk(1.0, vec![batch(3), batch(6)]), chunk(2.0, vec![batch(3)])] {
            slab.push_chunk(&chunk);
            slab.push_batches(&chunk.opaque, &mut draws);
        }
        let placed: Vec<_> = draws
            .iter()
            .map(|d| (d.indices.clone(), d.base_vertex, d.chunk))
            .collect();
        assert_eq!(placed, [(0..3, 0, 0), (3..9, 3, 0), (9..12, 9, 1)]);
        assert_eq!(slab.chunks, [[1.0, 0.0, 0.0, 0.5], [2.0, 0.0, 0.0, 0.5]]);
        assert_eq!(slab.vertex_bytes(), 12 * 20);
    }

    #[test]
    fn streamed_pixels_match_the_whole_mesh() {
        let pack = ResourcePackSource::builtin_procedural();
        let mesh_config = MeshConfig::default();
        let s = scene();
        // Off-axis, so that pixel centres do not all fall on texel edges.
        let config = RenderConfig {
            width: 480,
            height: 360,
            yaw: 37.3,
            pitch: 28.1,
            grid: Some(Default::default()),
            ..Default::default()
        };
        let mesh = s.to_mesh(&pack, &mesh_config).unwrap();
        let expected = match super::super::render_meshes(&[mesh], &config, None) {
            Err(RenderError::NoGpuAdapter) => return,
            result => result.unwrap(),
        };
        // One slab for everything, then one per chunk.
        for slab_bytes in [usize::MAX, 1] {
            let streamed =
                render_in_slabs(&s, &pack, &mesh_config, &config, slab_bytes).unwrap();
            assert_eq!(streamed.len(), expected.len());
            let differing = streamed
                .as_chunks::<4>()
                .0
                .iter()
                .zip(expected.as_chunks::<4>().0)
                .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 8))
                .count();
            let pixels = expected.len() / 4;
            assert!(
                differing * 200 < pixels,
                "{differing} of {pixels} pixels differ with slabs of {slab_bytes} bytes"
            );
        }
    }
}
