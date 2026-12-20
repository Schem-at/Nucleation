//! `wgpu` GPU compute backend for [`Circuit`] and [`ClockedPlan`].
//!
//! Compiles the 5-op branchless signal IR to 128-bit `vec4<u32>` WGSL compute
//! shaders executing natively on Apple Metal, Vulkan, DX12, or WebGPU:
//! - **Pure-digital circuits (`DigitalBitSliced128`):** **128 evaluations per GPU thread**.
//! - **Analog circuits (`AnalogSwar16x8`):** **16 `0..=15` evaluations per GPU thread**
//!   via 4×8-bit SWAR inside `vec4<u32>` (zero branches, 4× less VRAM bandwidth).
//! - **Clocked circuits (`GpuClocked`):** runs thousands of independent multi-cycle
//!   rollouts simultaneously with latch state kept resident in GPU storage buffers
//!   across every cycle (one single queue submission).

use std::sync::{Arc, Mutex, OnceLock};

use bytemuck::{Pod, Zeroable};

use crate::{Circuit, ClockedPlan, CompileError, Pos, Simulation, WgslMode, WgslProgram};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct UniformParams {
    count: u32,
    stride: u32,
    _pad0: u32,
    _pad1: u32,
}

/// Shared `wgpu` compute device + queue + bind-group layout.
pub struct GpuContext {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    bgl: wgpu::BindGroupLayout,
    adapter_name: String,
    backend_name: String,
}

static SHARED_CTX: OnceLock<Result<Arc<GpuContext>, String>> = OnceLock::new();

impl GpuContext {
    /// Obtain (or lazily initialize) the process-wide shared GPU compute context.
    pub fn shared() -> Result<Arc<Self>, CompileError> {
        let res = SHARED_CTX.get_or_init(|| Self::new().map(Arc::new).map_err(|e| e.to_string()));
        match res {
            Ok(ctx) => Ok(Arc::clone(ctx)),
            Err(msg) => Err(CompileError::Gpu(msg.clone())),
        }
    }

    /// Create a dedicated `wgpu` compute context (prefers high-performance hardware GPU).
    pub fn new() -> Result<Self, CompileError> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Result<Self, CompileError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            flags: wgpu::InstanceFlags::default(),
            memory_budget_thresholds: Default::default(),
            backend_options: Default::default(),
            display: None,
        });

        let adapter = match instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await
        {
            Ok(a) => a,
            Err(_) => instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: true,
                    ..Default::default()
                })
                .await
                .map_err(|e| CompileError::Gpu(format!("no GPU adapter available: {e}")))?,
        };

        let info = adapter.get_info();
        let cpu_adapter = info.device_type == wgpu::DeviceType::Cpu;
        let memory_hints = if cpu_adapter {
            wgpu::MemoryHints::MemoryUsage
        } else {
            wgpu::MemoryHints::Performance
        };

        let limits = adapter.limits();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("mc_tick_jit_gpu"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits {
                    max_storage_buffer_binding_size: limits.max_storage_buffer_binding_size,
                    max_buffer_size: limits.max_buffer_size,
                    max_storage_buffers_per_shader_stage: limits
                        .max_storage_buffers_per_shader_stage
                        .min(8),
                    ..wgpu::Limits::downlevel_defaults()
                },
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints,
                trace: wgpu::Trace::Off,
            })
            .await
            .map_err(|e| CompileError::Gpu(format!("request GPU device: {e}")))?;

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mc_tick_jit_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        Ok(Self {
            device,
            queue,
            bgl,
            adapter_name: info.name,
            backend_name: format!("{:?}", info.backend),
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn backend_name(&self) -> &str {
        &self.backend_name
    }

    fn compile_pipelines(&self, program: &WgslProgram) -> Vec<wgpu::ComputePipeline> {
        let layout = self
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("mc_tick_jit_pl"),
                bind_group_layouts: &[Some(&self.bgl)],
                immediate_size: 0,
            });
        program
            .kernels
            .iter()
            .enumerate()
            .map(|(idx, kernel)| {
                let module = self
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some(&format!("mc_tick_jit_chunk_{idx}")),
                        source: wgpu::ShaderSource::Wgsl(kernel.source.as_str().into()),
                    });
                self.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(&format!("mc_tick_jit_pipe_{idx}")),
                        layout: Some(&layout),
                        module: &module,
                        entry_point: Some(kernel.entry_point),
                        compilation_options: Default::default(),
                        cache: None,
                    })
            })
            .collect()
    }
}

struct CachedBuffers {
    /// Capacity in `vec4<u32>` lanes (16 bytes per lane).
    capacity_lanes: usize,
    params_buf: wgpu::Buffer,
    inputs_buf: wgpu::Buffer,
    _scratch_buf: wgpu::Buffer,
    outputs_buf: wgpu::Buffer,
    readback_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// GPU-compiled combinational redstone circuit (`wgpu` 128-bit `vec4<u32>` WGSL compute shaders).
pub struct Gpu {
    ctx: Arc<GpuContext>,
    program: WgslProgram,
    pipelines: Vec<wgpu::ComputePipeline>,
    cached: Mutex<Option<CachedBuffers>>,
}

impl Gpu {
    /// Compile a traced [`Circuit`] onto the default shared GPU device.
    pub fn compile(plan: Circuit) -> Result<Self, CompileError> {
        Self::compile_with_context(GpuContext::shared()?, plan)
    }

    /// Compile a traced [`Circuit`] onto a specific [`GpuContext`].
    pub fn compile_with_context(
        ctx: Arc<GpuContext>,
        plan: Circuit,
    ) -> Result<Self, CompileError> {
        let program = WgslProgram::lower(&plan);
        let pipelines = ctx.compile_pipelines(&program);
        Ok(Self {
            ctx,
            program,
            pipelines,
            cached: Mutex::new(None),
        })
    }

    pub fn mode(&self) -> WgslMode {
        self.program.mode
    }
    pub fn inputs(&self) -> usize {
        self.program.inputs
    }
    pub fn outputs(&self) -> usize {
        self.program.outputs
    }
    pub fn operations(&self) -> usize {
        self.program.ops
    }
    pub fn shader_count(&self) -> usize {
        self.pipelines.len()
    }
    pub fn scratch_slots(&self) -> usize {
        self.program.scratch_slots
    }
    pub fn adapter_name(&self) -> &str {
        self.ctx.adapter_name()
    }
    pub fn backend_name(&self) -> &str {
        self.ctx.backend_name()
    }
    pub fn wgsl(&self) -> &WgslProgram {
        &self.program
    }

    fn ensure_buffers(&self, guard: &mut Option<CachedBuffers>, lanes: usize) {
        let need_alloc = guard.as_ref().is_none_or(|b| b.capacity_lanes < lanes);
        if !need_alloc {
            return;
        }
        let cap = lanes.max(64).next_power_of_two();
        let in_bytes = ((self.program.inputs.max(1) * cap) * 16) as u64;
        let scratch_bytes = ((self.program.scratch_slots.max(1) * cap) * 16) as u64;
        let out_bytes = ((self.program.outputs.max(1) * cap) * 16) as u64;

        let params_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("jit_params"),
            size: std::mem::size_of::<UniformParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let inputs_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("jit_inputs"),
            size: in_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scratch_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("jit_scratch"),
            size: scratch_bytes,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let outputs_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("jit_outputs"),
            size: out_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("jit_readback"),
            size: out_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = self.ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("jit_bg"),
            layout: &self.ctx.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: inputs_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: scratch_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: outputs_buf.as_entire_binding(),
                },
            ],
        });
        *guard = Some(CachedBuffers {
            capacity_lanes: cap,
            params_buf,
            inputs_buf,
            _scratch_buf: scratch_buf,
            outputs_buf,
            readback_buf,
            bind_group,
        });
    }

    fn dispatch_vec4_soa(
        &self,
        inputs_soa: &[[u32; 4]],
        lanes: usize,
        repeats: usize,
    ) -> Result<Vec<[u32; 4]>, CompileError> {
        if lanes == 0 {
            return Ok(Vec::new());
        }
        let expected_in = self.program.inputs * lanes;
        if inputs_soa.len() != expected_in {
            return Err(CompileError::WidthMismatch {
                expected_inputs: expected_in,
                got_inputs: inputs_soa.len(),
                expected_outputs: self.program.outputs * lanes,
                got_outputs: 0,
            });
        }
        let mut guard = self
            .cached
            .lock()
            .map_err(|_| CompileError::Gpu("GPU buffer lock poisoned".into()))?;
        self.ensure_buffers(&mut guard, lanes);
        let bufs = guard.as_ref().unwrap();

        let params = UniformParams {
            count: lanes as u32,
            stride: lanes as u32,
            _pad0: 0,
            _pad1: 0,
        };
        self.ctx
            .queue
            .write_buffer(&bufs.params_buf, 0, bytemuck::bytes_of(&params));
        if !inputs_soa.is_empty() {
            self.ctx
                .queue
                .write_buffer(&bufs.inputs_buf, 0, bytemuck::cast_slice(inputs_soa));
        }

        let workgroups = (lanes as u32).div_ceil(self.program.workgroup_size);
        let out_vecs = self.program.outputs * lanes;
        let out_bytes = (out_vecs * 16) as u64;

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("jit_eval_enc"),
            });
        for _ in 0..repeats.max(1) {
            for pipe in &self.pipelines {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("jit_pass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &bufs.bind_group, &[]);
                pass.dispatch_workgroups(workgroups, 1, 1);
            }
        }
        if out_bytes > 0 {
            encoder.copy_buffer_to_buffer(&bufs.outputs_buf, 0, &bufs.readback_buf, 0, out_bytes);
        }
        self.ctx.queue.submit(Some(encoder.finish()));

        if out_bytes == 0 {
            let _ = self.ctx.device.poll(wgpu::PollType::wait_indefinitely());
            return Ok(Vec::new());
        }

        let slice = bufs.readback_buf.slice(0..out_bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.ctx.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| CompileError::Gpu("GPU map callback dropped".into()))?
            .map_err(|e| CompileError::Gpu(format!("GPU readback map failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| CompileError::Gpu(format!("GPU mapped range failed: {e}")))?;
        let out: Vec<[u32; 4]> = bytemuck::cast_slice(&mapped).to_vec();
        drop(mapped);
        bufs.readback_buf.unmap();
        Ok(out)
    }

    /// Zero-packing-overhead 128-wide pure-digital bit-sliced GPU evaluation.
    ///
    /// `inputs_soa` has length `self.inputs() * lanes` where each `[u32; 4]` holds
    /// **128 independent circuit evaluations** in SoA layout.
    pub fn eval_packed_digital_128(
        &self,
        inputs_soa: &[[u32; 4]],
        lanes: usize,
    ) -> Result<Vec<[u32; 4]>, CompileError> {
        if self.program.mode != WgslMode::DigitalBitSliced128 {
            return Err(CompileError::Gpu(
                "eval_packed_digital_128 requires a pure-digital circuit".into(),
            ));
        }
        self.dispatch_vec4_soa(inputs_soa, lanes, 1)
    }

    /// Zero-packing-overhead 16-wide SWAR analog GPU evaluation (`0..=15` packed 4 bytes per `u32`).
    ///
    /// `inputs_soa` has length `self.inputs() * lanes` where each `[u32; 4]` holds
    /// **16 independent analog evaluations** in SoA layout (each byte is `0` or `15`).
    pub fn eval_packed_analog_16(
        &self,
        inputs_soa: &[[u32; 4]],
        lanes: usize,
    ) -> Result<Vec<[u32; 4]>, CompileError> {
        if self.program.mode != WgslMode::AnalogSwar16x8 {
            return Err(CompileError::Gpu(
                "eval_packed_analog_16 requires an analog circuit".into(),
            ));
        }
        self.dispatch_vec4_soa(inputs_soa, lanes, 1)
    }

    /// Benchmark helper: run `repeats` back-to-back GPU dispatches on pre-packed
    /// SoA lanes in one single command buffer submission (measures sustained
    /// compute throughput amortized over upload/readback).
    pub fn eval_packed_repeated(
        &self,
        inputs_soa: &[[u32; 4]],
        lanes: usize,
        repeats: usize,
    ) -> Result<Vec<[u32; 4]>, CompileError> {
        self.dispatch_vec4_soa(inputs_soa, lanes, repeats)
    }

    /// High-level batch evaluation matching [`Circuit::evaluate`] semantics.
    /// Automatically packs 128 evaluations per thread (digital) or 16 per thread (analog SWAR).
    pub fn eval_batch(&self, rows: &[&[bool]]) -> Result<Vec<Vec<u8>>, CompileError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let n_in = self.program.inputs;
        let n_out = self.program.outputs;
        for row in rows {
            if row.len() != n_in {
                return Err(CompileError::WidthMismatch {
                    expected_inputs: n_in,
                    got_inputs: row.len(),
                    expected_outputs: n_out,
                    got_outputs: n_out,
                });
            }
        }
        let n_rows = rows.len();
        match self.program.mode {
            WgslMode::DigitalBitSliced128 => {
                let lanes = n_rows.div_ceil(128);
                let mut packed_in = vec![[0u32; 4]; n_in * lanes];
                for (r, row) in rows.iter().enumerate() {
                    let lane = r / 128;
                    let word = (r % 128) / 32;
                    let bit = 1u32 << (r % 32);
                    for (i, &val) in row.iter().enumerate() {
                        if val {
                            packed_in[i * lanes + lane][word] |= bit;
                        }
                    }
                }
                let packed_out = self.dispatch_vec4_soa(&packed_in, lanes, 1)?;
                let mut out = vec![vec![0u8; n_out]; n_rows];
                for (r, dst) in out.iter_mut().enumerate() {
                    let lane = r / 128;
                    let word = (r % 128) / 32;
                    let bit = 1u32 << (r % 32);
                    for (o, slot) in dst.iter_mut().enumerate() {
                        *slot = if (packed_out[o * lanes + lane][word] & bit) != 0 {
                            15
                        } else {
                            0
                        };
                    }
                }
                Ok(out)
            }
            WgslMode::AnalogSwar16x8 => {
                let lanes = n_rows.div_ceil(16);
                let mut packed_in = vec![[0u32; 4]; n_in * lanes];
                for (r, row) in rows.iter().enumerate() {
                    let lane = r / 16;
                    let word = (r % 16) / 4;
                    let shift = (r % 4) * 8;
                    for (i, &val) in row.iter().enumerate() {
                        if val {
                            packed_in[i * lanes + lane][word] |= 15u32 << shift;
                        }
                    }
                }
                let packed_out = self.dispatch_vec4_soa(&packed_in, lanes, 1)?;
                let mut out = vec![vec![0u8; n_out]; n_rows];
                for (r, dst) in out.iter_mut().enumerate() {
                    let lane = r / 16;
                    let word = (r % 16) / 4;
                    let shift = (r % 4) * 8;
                    for (o, slot) in dst.iter_mut().enumerate() {
                        *slot = ((packed_out[o * lanes + lane][word] >> shift) & 0xff) as u8;
                    }
                }
                Ok(out)
            }
        }
    }
}

struct GpuPhase {
    program: WgslProgram,
    pipelines: Vec<wgpu::ComputePipeline>,
    held: Vec<usize>,
}

/// GPU-compiled two-phase clocked circuit capable of running thousands of
/// independent multi-cycle rollouts simultaneously with latch state kept
/// resident in GPU memory across every cycle (one single queue submission).
pub struct GpuClocked {
    ctx: Arc<GpuContext>,
    mode: WgslMode,
    low: GpuPhase,
    high: GpuPhase,
    initial: Vec<bool>,
    inputs: usize,
    probes: usize,
}

impl GpuClocked {
    pub fn compile(
        sim: &Simulation,
        inputs: &[Pos],
        clock: Pos,
        probes: &[Pos],
    ) -> Result<Self, CompileError> {
        let plan = ClockedPlan::compile(sim, inputs, clock, probes)?;
        Self::from_plan(plan)
    }

    pub fn from_plan(plan: ClockedPlan) -> Result<Self, CompileError> {
        Self::from_plan_with_context(GpuContext::shared()?, plan)
    }

    pub fn from_plan_with_context(
        ctx: Arc<GpuContext>,
        plan: ClockedPlan,
    ) -> Result<Self, CompileError> {
        let mode = if plan.low.circuit.is_pure_digital() && plan.high.circuit.is_pure_digital() {
            WgslMode::DigitalBitSliced128
        } else {
            WgslMode::AnalogSwar16x8
        };
        let low_prog = WgslProgram::lower_with_mode(&plan.low.circuit, mode);
        let high_prog = WgslProgram::lower_with_mode(&plan.high.circuit, mode);
        let low_pipes = ctx.compile_pipelines(&low_prog);
        let high_pipes = ctx.compile_pipelines(&high_prog);
        Ok(Self {
            ctx,
            mode,
            low: GpuPhase {
                program: low_prog,
                pipelines: low_pipes,
                held: plan.low.held,
            },
            high: GpuPhase {
                program: high_prog,
                pipelines: high_pipes,
                held: plan.high.held,
            },
            initial: plan.initial,
            inputs: plan.inputs,
            probes: plan.probes,
        })
    }

    pub fn mode(&self) -> WgslMode {
        self.mode
    }
    pub fn storage_elements(&self) -> usize {
        self.initial.len()
    }
    pub fn operations(&self) -> usize {
        self.low.program.ops + self.high.program.ops
    }
    pub fn adapter_name(&self) -> &str {
        self.ctx.adapter_name()
    }

    /// Run `sequences.len()` independent clocked rollouts of equal cycle count `T`
    /// simultaneously on the GPU, keeping all latch states resident in GPU memory
    /// across all `T` cycles and returning `[seq_idx][cycle_idx][probe_idx]`.
    pub fn run_parallel_cycles(
        &self,
        sequences: &[Vec<Vec<bool>>],
    ) -> Result<Vec<Vec<Vec<u8>>>, CompileError> {
        let n_seq = sequences.len();
        if n_seq == 0 {
            return Ok(Vec::new());
        }
        let n_cycles = sequences[0].len();
        if n_cycles == 0 {
            return Ok(vec![Vec::new(); n_seq]);
        }
        for seq in sequences {
            if seq.len() != n_cycles {
                return Err(CompileError::Other(
                    "all parallel clocked sequences must have the same cycle length".into(),
                ));
            }
            for row in seq {
                if row.len() != self.inputs {
                    return Err(CompileError::WidthMismatch {
                        expected_inputs: self.inputs,
                        got_inputs: row.len(),
                        expected_outputs: self.probes,
                        got_outputs: self.probes,
                    });
                }
            }
        }

        let digital = self.mode == WgslMode::DigitalBitSliced128;
        let evals_per_lane = self.mode.evals_per_lane();
        let lanes = n_seq.div_ceil(evals_per_lane);
        let lane_bytes = (lanes * 16) as u64;
        let n_latches = self.initial.len();

        let data_vecs_per_cycle = self.inputs * lanes;
        let mut all_data = vec![[0u32; 4]; n_cycles * data_vecs_per_cycle];
        if self.inputs > 0 {
            if digital {
                for (s, seq) in sequences.iter().enumerate() {
                    let lane = s / 128;
                    let word = (s % 128) / 32;
                    let bit = 1u32 << (s % 32);
                    for (t, row) in seq.iter().enumerate() {
                        let base = t * data_vecs_per_cycle;
                        for (i, &val) in row.iter().enumerate() {
                            if val {
                                all_data[base + i * lanes + lane][word] |= bit;
                            }
                        }
                    }
                }
            } else {
                for (s, seq) in sequences.iter().enumerate() {
                    let lane = s / 16;
                    let word = (s % 16) / 4;
                    let shift = (s % 4) * 8;
                    for (t, row) in seq.iter().enumerate() {
                        let base = t * data_vecs_per_cycle;
                        for (i, &val) in row.iter().enumerate() {
                            if val {
                                all_data[base + i * lanes + lane][word] |= 15u32 << shift;
                            }
                        }
                    }
                }
            }
        }

        let mut init_state = vec![[0u32; 4]; n_latches.max(1) * lanes];
        let on_vec = if digital {
            [0xffff_ffffu32; 4]
        } else {
            [0x0f0f_0f0fu32; 4]
        };
        for (l, &powered) in self.initial.iter().enumerate() {
            if powered {
                let start = l * lanes;
                init_state[start..start + lanes].fill(on_vec);
            }
        }

        let dev = &self.ctx.device;
        let params = UniformParams {
            count: lanes as u32,
            stride: lanes as u32,
            _pad0: 0,
            _pad1: 0,
        };
        let params_buf = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("clk_params"),
            size: std::mem::size_of::<UniformParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&params_buf, 0, bytemuck::bytes_of(&params));

        let all_data_buf = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("clk_all_data"),
            size: ((all_data.len().max(1)) * 16) as u64,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !all_data.is_empty() {
            self.ctx
                .queue
                .write_buffer(&all_data_buf, 0, bytemuck::cast_slice(&all_data));
        }

        let state_buf = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("clk_state"),
            size: (init_state.len() * 16) as u64,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.ctx
            .queue
            .write_buffer(&state_buf, 0, bytemuck::cast_slice(&init_state));

        let make_phase_bufs = |phase: &GpuPhase, tag: &str| {
            let in_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("clk_{tag}_in")),
                size: ((phase.program.inputs.max(1) * lanes) * 16) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let scratch_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("clk_{tag}_scratch")),
                size: ((phase.program.scratch_slots.max(1) * lanes) * 16) as u64,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let out_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("clk_{tag}_out")),
                size: ((phase.program.outputs.max(1) * lanes) * 16) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let bg = dev.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(&format!("clk_{tag}_bg")),
                layout: &self.ctx.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: in_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: scratch_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: out_buf.as_entire_binding(),
                    },
                ],
            });
            (in_buf, out_buf, bg)
        };

        let (low_in, low_out, low_bg) = make_phase_bufs(&self.low, "low");
        let (high_in, high_out, high_bg) = make_phase_bufs(&self.high, "high");

        let probes_bytes_per_cycle = (self.probes * lanes * 16) as u64;
        let total_probe_bytes = (n_cycles as u64 * probes_bytes_per_cycle).max(16);
        let readback_buf = dev.create_buffer(&wgpu::BufferDescriptor {
            label: Some("clk_readback"),
            size: total_probe_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let wg_low = (lanes as u32).div_ceil(self.low.program.workgroup_size);
        let wg_high = (lanes as u32).div_ceil(self.high.program.workgroup_size);
        let data_bytes_per_cycle = (data_vecs_per_cycle * 16) as u64;
        let latches_bytes = (n_latches * lanes * 16) as u64;

        let mut encoder = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("clk_rollout_enc"),
        });

        for t in 0..n_cycles {
            let data_off = t as u64 * data_bytes_per_cycle;

            // --- Phase 0: clock LOW ---
            if data_bytes_per_cycle > 0 {
                encoder.copy_buffer_to_buffer(
                    &all_data_buf,
                    data_off,
                    &low_in,
                    0,
                    data_bytes_per_cycle,
                );
            }
            for (h, &latch_idx) in self.low.held.iter().enumerate() {
                encoder.copy_buffer_to_buffer(
                    &state_buf,
                    latch_idx as u64 * lane_bytes,
                    &low_in,
                    (self.inputs + h) as u64 * lane_bytes,
                    lane_bytes,
                );
            }
            for pipe in &self.low.pipelines {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("clk_low_pass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &low_bg, &[]);
                pass.dispatch_workgroups(wg_low, 1, 1);
            }
            if latches_bytes > 0 {
                encoder.copy_buffer_to_buffer(
                    &low_out,
                    probes_bytes_per_cycle,
                    &state_buf,
                    0,
                    latches_bytes,
                );
            }

            // --- Phase 1: clock HIGH ---
            if data_bytes_per_cycle > 0 {
                encoder.copy_buffer_to_buffer(
                    &all_data_buf,
                    data_off,
                    &high_in,
                    0,
                    data_bytes_per_cycle,
                );
            }
            for (h, &latch_idx) in self.high.held.iter().enumerate() {
                encoder.copy_buffer_to_buffer(
                    &state_buf,
                    latch_idx as u64 * lane_bytes,
                    &high_in,
                    (self.inputs + h) as u64 * lane_bytes,
                    lane_bytes,
                );
            }
            for pipe in &self.high.pipelines {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("clk_high_pass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &high_bg, &[]);
                pass.dispatch_workgroups(wg_high, 1, 1);
            }
            if latches_bytes > 0 {
                encoder.copy_buffer_to_buffer(
                    &high_out,
                    probes_bytes_per_cycle,
                    &state_buf,
                    0,
                    latches_bytes,
                );
            }
            if probes_bytes_per_cycle > 0 {
                encoder.copy_buffer_to_buffer(
                    &high_out,
                    0,
                    &readback_buf,
                    t as u64 * probes_bytes_per_cycle,
                    probes_bytes_per_cycle,
                );
            }
        }

        self.ctx.queue.submit(Some(encoder.finish()));

        if self.probes == 0 {
            let _ = dev.poll(wgpu::PollType::wait_indefinitely());
            return Ok(vec![vec![Vec::new(); n_cycles]; n_seq]);
        }

        let slice = readback_buf.slice(0..total_probe_bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = dev.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|_| CompileError::Gpu("GPU clocked readback dropped".into()))?
            .map_err(|e| CompileError::Gpu(format!("GPU clocked readback failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| CompileError::Gpu(format!("GPU clocked mapped range failed: {e}")))?;
        let raw: &[[u32; 4]] = bytemuck::cast_slice(&mapped);

        let mut results = vec![vec![vec![0u8; self.probes]; n_cycles]; n_seq];
        let vecs_per_cycle = self.probes * lanes;
        if digital {
            for (s, seq_out) in results.iter_mut().enumerate() {
                let lane = s / 128;
                let word = (s % 128) / 32;
                let bit = 1u32 << (s % 32);
                for (t, cycle_out) in seq_out.iter_mut().enumerate() {
                    let base = t * vecs_per_cycle;
                    for (p, dst) in cycle_out.iter_mut().enumerate() {
                        *dst = if (raw[base + p * lanes + lane][word] & bit) != 0 {
                            15
                        } else {
                            0
                        };
                    }
                }
            }
        } else {
            for (s, seq_out) in results.iter_mut().enumerate() {
                let lane = s / 16;
                let word = (s % 16) / 4;
                let shift = (s % 4) * 8;
                for (t, cycle_out) in seq_out.iter_mut().enumerate() {
                    let base = t * vecs_per_cycle;
                    for (p, dst) in cycle_out.iter_mut().enumerate() {
                        *dst = ((raw[base + p * lanes + lane][word] >> shift) & 0xff) as u8;
                    }
                }
            }
        }

        drop(mapped);
        readback_buf.unmap();
        Ok(results)
    }
}
