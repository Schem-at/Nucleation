//! `wgpu` Metal/Vulkan/DX12 GPU parallel executor for [`TickGraph`].
//!
//! Runs `M` independent instances of a compiled static redstone circuit (such as
//! a 930k-block pipelined RISC-V CPU) in lockstep on the GPU using one static
//! WGSL compute shader and ping-pong state buffers.
//!
//! Each GPU thread packs **8 independent circuit instances** into a single
//! 128-bit `vec4<u32>` (16 bits per instance: `output(4b) | locked(1b) | timer(5b)`),
//! loading static graph topology (`nodes` + CSR `edges`) once per 8 instances
//! and performing coalesced 128-bit SoA state reads/writes. All `T` ticks execute
//! in a single GPU command submission with zero intermediate CPU readbacks.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};

use crate::{CompileError, GpuContext, Pos, TickGraph, TickNodeKind};

const WORKGROUP_SIZE: u32 = 64;
const LANES_PER_GROUP: usize = 8;

const KIND_REPEATER: u32 = 0;
const KIND_COMPARATOR: u32 = 1;
const KIND_TORCH: u32 = 2;
const KIND_LAMP: u32 = 3;
const KIND_LEVER: u32 = 4;
const KIND_BUTTON: u32 = 5;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TickUniforms {
    num_nodes: u32,
    num_groups: u32,
    total_threads: u32,
    row_stride: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuNode {
    /// bits 0..3: kind, bits 4..8: delay (or subtract bit), bits 8..12: rear_const, bits 12..16: side_const,
    /// bits 16..21: container_direct (0..=15, or 31 = none), bits 21..26: container_through (0..=15, or 31 = none)
    packed: u32,
    rear_start: u32,
    /// low 16 bits: rear_len, high 16 bits: side_len
    lens: u32,
    side_start: u32,
}

const TICK_GRAPH_WGSL: &str = r#"
struct Uniforms {
  num_nodes: u32,
  num_groups: u32,
  total_threads: u32,
  row_stride: u32,
}

struct GpuNode {
  packed: u32,
  rear_start: u32,
  lens: u32,
  side_start: u32,
}

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var<storage, read> nodes: array<GpuNode>;
@group(0) @binding(2) var<storage, read> edges: array<u32>;
@group(0) @binding(3) var<storage, read> state_in: array<vec4<u32>>;
@group(0) @binding(4) var<storage, read_write> state_out: array<vec4<u32>>;

// Evaluate `len` CSR edges simultaneously across all 8 packed 16-bit instances
// in group `grp`. Returns 8 nibbles packed into two u32s:
//   res.x: lanes 0..3 (4 bits each), res.y: lanes 4..7 (4 bits each).
fn eval_edges8(grp: u32, start: u32, len: u32, floor_val: u32) -> vec2<u32> {
  var v0: u32 = floor_val;
  var v1: u32 = floor_val;
  var v2: u32 = floor_val;
  var v3: u32 = floor_val;
  var v4: u32 = floor_val;
  var v5: u32 = floor_val;
  var v6: u32 = floor_val;
  var v7: u32 = floor_val;
  if (floor_val < 15u && len > 0u) {
    let ng = u.num_groups;
    for (var i: u32 = 0u; i < len; i = i + 1u) {
      let e = edges[start + i];
      let src = e >> 4u;
      let loss = e & 15u;
      let sv = state_in[src * ng + grp];
      let o0 = sv.x & 15u;
      let o1 = (sv.x >> 16u) & 15u;
      let o2 = sv.y & 15u;
      let o3 = (sv.y >> 16u) & 15u;
      let o4 = sv.z & 15u;
      let o5 = (sv.z >> 16u) & 15u;
      let o6 = sv.w & 15u;
      let o7 = (sv.w >> 16u) & 15u;
      v0 = max(v0, select(0u, o0 - loss, o0 > loss));
      v1 = max(v1, select(0u, o1 - loss, o1 > loss));
      v2 = max(v2, select(0u, o2 - loss, o2 > loss));
      v3 = max(v3, select(0u, o3 - loss, o3 > loss));
      v4 = max(v4, select(0u, o4 - loss, o4 > loss));
      v5 = max(v5, select(0u, o5 - loss, o5 > loss));
      v6 = max(v6, select(0u, o6 - loss, o6 > loss));
      v7 = max(v7, select(0u, o7 - loss, o7 > loss));
    }
  }
  let lo = v0 | (v1 << 4u) | (v2 << 8u) | (v3 << 12u);
  let hi = v4 | (v5 << 4u) | (v6 << 8u) | (v7 << 12u);
  return vec2<u32>(lo, hi);
}

fn step_lane(
  cur: u32,
  kind: u32,
  param: u32,
  rear_in: u32,
  side_in: u32,
  c_dir: u32,
  c_thr: u32,
) -> u32 {
  var out_val = cur & 15u;
  var locked = (cur >> 4u) & 1u;
  var timer = (cur >> 5u) & 31u;

  if (kind == 0u) {
    // Repeater: param = delay (2,4,6,8)
    locked = select(0u, 1u, side_in > 0u);
    if (timer == 1u) {
      if (locked == 0u) {
        if (out_val != 0u && rear_in == 0u) {
          out_val = 0u;
          timer = 0u;
        } else if (out_val == 0u) {
          out_val = 15u;
          timer = select(param, 0u, rear_in > 0u);
        } else {
          timer = 0u;
        }
      } else {
        timer = 0u;
      }
    } else if (timer > 1u) {
      timer = timer - 1u;
    } else if (locked == 0u && ((rear_in > 0u) != (out_val != 0u))) {
      timer = param - 1u;
    }
  } else if (kind == 1u) {
    // Comparator: param = subtract (0 or 1)
    var rear: u32;
    if (c_dir < 16u) {
      rear = c_dir;
    } else {
      rear = rear_in;
      if (rear < 15u && c_thr < 16u) {
        rear = c_thr;
      }
    }
    var want: u32 = 0u;
    if (rear > 0u) {
      if (param != 0u) {
        want = select(0u, rear - side_in, rear > side_in);
      } else {
        want = select(0u, rear, rear >= side_in);
      }
    }
    if (timer == 1u) {
      out_val = want;
      timer = 0u;
    } else if (timer > 1u) {
      timer = timer - 1u;
    } else if (want != out_val) {
      timer = 1u;
    }
  } else if (kind == 2u) {
    // Torch
    let powered = rear_in > 0u;
    if (timer == 1u) {
      if ((out_val != 0u) == powered) {
        out_val = select(15u, 0u, powered);
      }
      timer = 0u;
    } else if (timer > 1u) {
      timer = timer - 1u;
    } else if ((out_val != 0u) == powered) {
      timer = 1u;
    }
  } else if (kind == 3u) {
    // Lamp (0-tick turn-on, 4-tick turn-off)
    if (rear_in > 0u) {
      out_val = 15u;
      timer = 0u;
    } else if (timer == 1u) {
      out_val = 0u;
      timer = 0u;
    } else if (timer > 1u) {
      timer = timer - 1u;
    } else if (out_val != 0u) {
      timer = 3u;
    }
  } else if (kind == 5u) {
    // Button
    if (timer == 1u) {
      out_val = 0u;
      timer = 0u;
    } else if (timer > 1u) {
      timer = timer - 1u;
    }
  }

  return (out_val & 15u) | (locked << 4u) | (timer << 5u);
}

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
  let tid: u32 = gid.x + gid.y * u.row_stride;
  if (tid >= u.total_threads) {
    return;
  }
  let ng = u.num_groups;
  let id = tid / ng;
  let grp = tid - id * ng;

  let cur = state_in[tid];
  let nd = nodes[id];
  let m = nd.packed;
  let kind = m & 7u;

  // Fast-path: Levers never change during a GPU tick run!
  if (kind == 4u) {
    state_out[tid] = cur;
    return;
  }

  let param = (m >> 4u) & 15u;
  let rear_const = (m >> 8u) & 15u;
  let side_const = (m >> 12u) & 15u;
  let c_dir = (m >> 16u) & 31u;
  let c_thr = (m >> 21u) & 31u;
  let rear_len = nd.lens & 65535u;
  let side_len = nd.lens >> 16u;

  var r8 = vec2<u32>(0u, 0u);
  if (kind != 5u && !(kind == 1u && c_dir < 16u)) {
    r8 = eval_edges8(grp, nd.rear_start, rear_len, rear_const);
  }
  var s8 = vec2<u32>(0u, 0u);
  if (kind == 0u || kind == 1u) {
    s8 = eval_edges8(grp, nd.side_start, side_len, side_const);
  }

  let l0 = step_lane(cur.x & 65535u, kind, param, r8.x & 15u, s8.x & 15u, c_dir, c_thr);
  let l1 = step_lane(cur.x >> 16u,   kind, param, (r8.x >> 4u) & 15u, (s8.x >> 4u) & 15u, c_dir, c_thr);
  let l2 = step_lane(cur.y & 65535u, kind, param, (r8.x >> 8u) & 15u, (s8.x >> 8u) & 15u, c_dir, c_thr);
  let l3 = step_lane(cur.y >> 16u,   kind, param, (r8.x >> 12u) & 15u, (s8.x >> 12u) & 15u, c_dir, c_thr);
  let l4 = step_lane(cur.z & 65535u, kind, param, r8.y & 15u, s8.y & 15u, c_dir, c_thr);
  let l5 = step_lane(cur.z >> 16u,   kind, param, (r8.y >> 4u) & 15u, (s8.y >> 4u) & 15u, c_dir, c_thr);
  let l6 = step_lane(cur.w & 65535u, kind, param, (r8.y >> 8u) & 15u, (s8.y >> 8u) & 15u, c_dir, c_thr);
  let l7 = step_lane(cur.w >> 16u,   kind, param, (r8.y >> 12u) & 15u, (s8.y >> 12u) & 15u, c_dir, c_thr);

  state_out[tid] = vec4<u32>(
    l0 | (l1 << 16u),
    l2 | (l3 << 16u),
    l4 | (l5 << 16u),
    l6 | (l7 << 16u),
  );
}
"#;

/// GPU-resident parallel tick-graph runner for running `M` independent instances
/// of a compiled [`TickGraph`] simultaneously across `T` game ticks.
pub struct GpuTickGraph {
    ctx: Arc<GpuContext>,
    pipeline: wgpu::ComputePipeline,
    bgl: wgpu::BindGroupLayout,
    nodes_buf: wgpu::Buffer,
    edges_buf: wgpu::Buffer,
    num_nodes: usize,
    initial_state16: Vec<u16>,
    graph: TickGraph,
}

impl GpuTickGraph {
    /// Upload a compiled [`TickGraph`] onto the shared GPU device.
    pub fn compile(graph: TickGraph) -> Result<Self, CompileError> {
        Self::compile_with_context(GpuContext::shared()?, graph)
    }

    /// Upload a compiled [`TickGraph`] onto a specific [`GpuContext`].
    pub fn compile_with_context(
        ctx: Arc<GpuContext>,
        graph: TickGraph,
    ) -> Result<Self, CompileError> {
        let dev = &ctx.device;
        let nodes = graph.nodes();
        let num_nodes = nodes.len();
        let side_offset = graph.rear_edges().len() as u32;

        let mut gpu_nodes = Vec::with_capacity(num_nodes.max(1));
        let mut initial_state16 = Vec::with_capacity(num_nodes);

        for (i, n) in nodes.iter().enumerate() {
            let (kind, param, c_dir, c_thr) = match n.kind {
                TickNodeKind::Repeater { delay, .. } => {
                    (KIND_REPEATER, u32::from(delay), 31u32, 31u32)
                }
                TickNodeKind::Comparator {
                    subtract,
                    container_direct,
                    container_through,
                    ..
                } => (
                    KIND_COMPARATOR,
                    u32::from(subtract),
                    container_direct.map(u32::from).unwrap_or(31),
                    container_through.map(u32::from).unwrap_or(31),
                ),
                TickNodeKind::Torch => (KIND_TORCH, 0, 31, 31),
                TickNodeKind::Lamp => (KIND_LAMP, 0, 31, 31),
                TickNodeKind::Lever => (KIND_LEVER, 0, 31, 31),
                TickNodeKind::Button { duration } => (KIND_BUTTON, u32::from(duration), 31, 31),
            };
            let packed = kind
                | (param << 4)
                | (u32::from(n.rear_const) << 8)
                | (u32::from(n.side_const) << 12)
                | (c_dir << 16)
                | (c_thr << 21);
            gpu_nodes.push(GpuNode {
                packed,
                rear_start: n.rear_start,
                lens: u32::from(n.rear_len) | (u32::from(n.side_len) << 16),
                side_start: side_offset + n.side_start,
            });
            let out = u16::from(graph.outputs()[i] & 15);
            let locked = u16::from(graph.locked_flags()[i] & 1);
            initial_state16.push(out | (locked << 4));
        }
        if gpu_nodes.is_empty() {
            gpu_nodes.push(GpuNode {
                packed: KIND_LEVER,
                rear_start: 0,
                lens: 0,
                side_start: 0,
            });
        }

        let mut edges_packed: Vec<u32> =
            Vec::with_capacity((graph.rear_edges().len() + graph.side_edges().len()).max(1));
        for e in graph.rear_edges() {
            edges_packed.push((e.src << 4) | u32::from(e.loss & 15));
        }
        for e in graph.side_edges() {
            edges_packed.push((e.src << 4) | u32::from(e.loss & 15));
        }
        if edges_packed.is_empty() {
            edges_packed.push(0);
        }

        let make_ro_buf = |label: &str, data: &[u8]| {
            let buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: data.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue.write_buffer(&buf, 0, data);
            buf
        };

        let nodes_buf = make_ro_buf("tg_nodes", bytemuck::cast_slice(&gpu_nodes));
        let edges_buf = make_ro_buf("tg_edges", bytemuck::cast_slice(&edges_packed));

        let buf_entry = |binding: u32, ty: wgpu::BufferBindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let bgl = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tg_bgl"),
            entries: &[
                buf_entry(0, wgpu::BufferBindingType::Uniform),
                buf_entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
                buf_entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
                buf_entry(3, wgpu::BufferBindingType::Storage { read_only: true }),
                buf_entry(4, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });

        let shader = dev.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tg_shader"),
            source: wgpu::ShaderSource::Wgsl(TICK_GRAPH_WGSL.into()),
        });
        let pl = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tg_pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("tg_pipe"),
            layout: Some(&pl),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        Ok(Self {
            ctx,
            pipeline,
            bgl,
            nodes_buf,
            edges_buf,
            num_nodes,
            initial_state16,
            graph,
        })
    }

    pub fn node_count(&self) -> usize {
        self.num_nodes
    }

    pub fn adapter_name(&self) -> &str {
        self.ctx.adapter_name()
    }

    pub fn node_at(&self, pos: Pos) -> Option<u32> {
        self.graph.node_at(pos)
    }

    /// Run `instances` parallel independent copies of the circuit for `ticks`
    /// game ticks on the GPU in one single command submission.
    ///
    /// `initial_actions[inst]` lists `(pos)` levers/buttons toggled/pressed at tick 0
    /// for instance `inst`. Returns final output strengths (`0..=15`) for every
    /// `(inst, node)` as a flat `[instances * num_nodes]` vector.
    pub fn run_parallel(
        &self,
        instances: usize,
        initial_actions: &[&[Pos]],
        ticks: u32,
    ) -> Result<Vec<u8>, CompileError> {
        if instances == 0 || self.num_nodes == 0 {
            return Ok(Vec::new());
        }

        let num_groups = instances.div_ceil(LANES_PER_GROUP);
        let total_groups = self.num_nodes * num_groups;

        // Pack SoA 8-wide 16-bit state: `state[node * num_groups + grp]` = `[u16; 8]` (16 bytes).
        let mut packed: Vec<[u16; 8]> = Vec::with_capacity(total_groups);
        for &init16 in &self.initial_state16 {
            let group_val = [init16; 8];
            for _ in 0..num_groups {
                packed.push(group_val);
            }
        }
        for inst in 0..instances {
            let grp = inst / LANES_PER_GROUP;
            let lane = inst % LANES_PER_GROUP;
            if let Some(actions) = initial_actions.get(inst) {
                for &pos in *actions {
                    if let Some(id) = self.graph.node_at(pos) {
                        let cell = &mut packed[id as usize * num_groups + grp][lane];
                        match self.graph.nodes()[id as usize].kind {
                            TickNodeKind::Lever => {
                                let cur_out = *cell & 15;
                                let next_out = if cur_out == 0 { 15 } else { 0 };
                                *cell = (*cell & !15) | next_out;
                            }
                            TickNodeKind::Button { duration } => {
                                *cell = 15 | (u16::from(duration) << 5);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        let wg_total = (total_groups as u32).div_ceil(WORKGROUP_SIZE);
        let wg_x = wg_total.min(65535).max(1);
        let wg_y = wg_total.div_ceil(wg_x).max(1);
        let dev = &self.ctx.device;
        let uniforms = TickUniforms {
            num_nodes: self.num_nodes as u32,
            num_groups: num_groups as u32,
            total_threads: total_groups as u32,
            row_stride: wg_x * WORKGROUP_SIZE,
        };
        let u_buf = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tg_u"),
            size: std::mem::size_of::<TickUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&u_buf, 0, bytemuck::bytes_of(&uniforms));

        let bytes = (total_groups * 16) as u64;
        let state_a = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tg_state_a"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let state_b = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tg_state_b"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&state_a, 0, bytemuck::cast_slice(&packed));

        let make_bg = |src: &wgpu::Buffer, dst: &wgpu::Buffer, label: &str| {
            dev.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: u_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.nodes_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.edges_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: src.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: dst.as_entire_binding(),
                    },
                ],
            })
        };

        let bg_ab = make_bg(&state_a, &state_b, "tg_ab");
        let bg_ba = make_bg(&state_b, &state_a, "tg_ba");
        let readback = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tg_readback"),
            size: bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut encoder = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("tg_enc"),
        });
        for t in 0..ticks {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("tg_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, if (t & 1) == 0 { &bg_ab } else { &bg_ba }, &[]);
            pass.dispatch_workgroups(wg_x, wg_y, 1);
        }
        let final_buf = if (ticks & 1) == 0 { &state_a } else { &state_b };
        encoder.copy_buffer_to_buffer(final_buf, 0, &readback, 0, bytes);
        self.ctx.queue.submit(Some(encoder.finish()));

        let slice = readback.slice(0..bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = dev.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| CompileError::Gpu("GPU tick-graph readback dropped".into()))?
            .map_err(|e| CompileError::Gpu(format!("GPU tick-graph readback failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| CompileError::Gpu(format!("GPU tick-graph mapped range: {e}")))?;
        let raw: &[[u16; 8]] = bytemuck::cast_slice(&mapped);
        let mut out = vec![0u8; instances * self.num_nodes];
        for id in 0..self.num_nodes {
            let row = id * num_groups;
            for inst in 0..instances {
                let grp = inst / LANES_PER_GROUP;
                let lane = inst % LANES_PER_GROUP;
                out[inst * self.num_nodes + id] = (raw[row + grp][lane] & 15) as u8;
            }
        }
        drop(mapped);
        readback.unmap();
        Ok(out)
    }
}
