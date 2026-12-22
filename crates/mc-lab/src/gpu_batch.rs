//! Real GPU compute backend (`wgpu` / Metal / Vulkan / DX12 WGSL) for
//! mass-parallel 32-lane bit-sliced redstone circuit evaluation and
//! GPU-accelerated genetic/evolutionary circuit optimization.
//!
//! # Architecture
//!
//! - **Direct compilation from [`SimdCircuit`] ([`GpuSimdEvaluator::compile`])**:
//!   flattens every gate (`Lever`, `Repeater` with delays `1..=4`, side-locking,
//!   and pulse stretching, `Comparator` with 4-bit analog `compare`/`subtract`
//!   and container inputs, floor/wall `Torch`, and `Lamp` with 0-tick ON /
//!   4-tick OFF), attenuated wire fan-ins, and fan-out adjacency lists into
//!   compact flat `u32` GPU storage buffers.
//! - **32 bit-sliced lanes (`u32`) per GPU thread**: a single 65,536-thread
//!   dispatch evaluates **2,097,152 parallel circuit instances / input vectors /
//!   distinct mutated repeater-delay & comparator-mode variants** simultaneously!
//! - **Dual execution paths**:
//!   1. [`GpuSimdEvaluator::eval_combinational_gpu`] — settled combinational
//!      evaluation (with specialized SSA WGSL codegen for pure-digital DAGs and
//!      4-bit bit-sliced analog DAG evaluation).
//!   2. [`GpuSimdEvaluator::eval_sequential_variants_gpu`] &
//!      [`GpuSimdEvaluator::score_scenarios_gpu`] — tick-accurate sequential
//!      simulation using a compact 7-`u32` bit-sliced timing wheel per node
//!      (tiled AoSoA for 100% simdgroup coalescing and zero cache-set aliasing)
//!      with on-GPU GA pass-mask & settle-latency scoring.
//! - **GPU Genetic Algorithm ([`evolve_gpu`])**: runs multi-generation elitist
//!   GA optimization directly on the GPU, scoring thousands of distinct genomes
//!   per Metal dispatch with minimal CPU↔GPU readback.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use mc_tick::Pos;

use crate::evolve::{
    CandidateScore, EvolutionConfig, EvolutionReport, Gene, GeneKind, GeneSpace,
    GenerationSummary, Genome, SimdEvalScenario,
};
use crate::simd_batch::{SimdCircuit, SimdEdge, SimdNode, SimdNodeKind};

const WORKGROUP_SIZE: u32 = 64;
const SIMD_CIRCUIT_WGSL: &str = include_str!("shaders/simd_circuit.wgsl");

const KIND_LEVER: u32 = 0;
const KIND_REPEATER: u32 = 1;
const KIND_COMPARATOR: u32 = 2;
const KIND_TORCH: u32 = 3;
const KIND_LAMP: u32 = 4;

const DIG_STRIDE: usize = 8;
const ANA_STRIDE: usize = 11;
const MAX_SSA_OPS: usize = 2048;

/// Shared `wgpu` compute device, queue, and reusable bind-group layouts.
pub struct GpuContext {
    device: wgpu::Device,
    queue: wgpu::Queue,
    main_bgl: wgpu::BindGroupLayout,
    ssa_bgl: wgpu::BindGroupLayout,
    comb_digital_pipe: wgpu::ComputePipeline,
    comb_analog_pipe: wgpu::ComputePipeline,
    seq_digital_pipe: wgpu::ComputePipeline,
    seq_analog_pipe: wgpu::ComputePipeline,
    seq_ga_digital_pipe: wgpu::ComputePipeline,
    seq_ga_analog_pipe: wgpu::ComputePipeline,
    max_storage_binding: u64,
    adapter_name: String,
    backend_name: String,
}

static SHARED_CTX: OnceLock<Result<Arc<GpuContext>, String>> = OnceLock::new();

impl GpuContext {
    /// Obtain (or lazily initialize) the process-wide shared GPU compute context.
    pub fn shared() -> Result<Arc<Self>, String> {
        let res = SHARED_CTX.get_or_init(|| Self::new().map(Arc::new));
        match res {
            Ok(ctx) => Ok(Arc::clone(ctx)),
            Err(msg) => Err(msg.clone()),
        }
    }

    /// Create a dedicated `wgpu` compute context (prefers high-performance GPU).
    pub fn new() -> Result<Self, String> {
        pollster::block_on(Self::new_async())
    }

    async fn new_async() -> Result<Self, String> {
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
                .map_err(|e| format!("no GPU adapter available: {e}"))?,
        };

        let info = adapter.get_info();
        let cpu_adapter = info.device_type == wgpu::DeviceType::Cpu;
        let memory_hints = if cpu_adapter {
            wgpu::MemoryHints::MemoryUsage
        } else {
            wgpu::MemoryHints::Performance
        };

        let limits = adapter.limits();
        let max_storage_binding = limits.max_storage_buffer_binding_size;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("mc_lab_gpu_compute"),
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
            .map_err(|e| format!("request GPU device failed: {e}"))?;

        let storage_ro = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let storage_rw = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };

        let main_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mc_lab_main_bgl"),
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
                storage_ro(1),
                storage_ro(2),
                storage_ro(3),
                storage_ro(4),
                storage_ro(5),
                storage_rw(6),
                storage_rw(7),
            ],
        });

        let ssa_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mc_lab_ssa_bgl"),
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
                storage_ro(1),
                storage_rw(2),
            ],
        });

        let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mc_lab_simd_circuit_wgsl"),
            source: wgpu::ShaderSource::Wgsl(SIMD_CIRCUIT_WGSL.into()),
        });

        let main_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mc_lab_main_pl"),
            bind_group_layouts: &[Some(&main_bgl)],
            immediate_size: 0,
        });

        let make_pipe = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&main_pl),
                module: &shader_module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let comb_digital_pipe = make_pipe("comb_digital_main");
        let comb_analog_pipe = make_pipe("comb_analog_main");
        let seq_digital_pipe = make_pipe("seq_digital_main");
        let seq_analog_pipe = make_pipe("seq_analog_main");
        let seq_ga_digital_pipe = make_pipe("seq_ga_score_digital_main");
        let seq_ga_analog_pipe = make_pipe("seq_ga_score_analog_main");

        Ok(Self {
            device,
            queue,
            main_bgl,
            ssa_bgl,
            comb_digital_pipe,
            comb_analog_pipe,
            seq_digital_pipe,
            seq_analog_pipe,
            seq_ga_digital_pipe,
            seq_ga_analog_pipe,
            max_storage_binding,
            adapter_name: info.name,
            backend_name: format!("{:?}", info.backend),
        })
    }

    /// Name of the active GPU hardware adapter (e.g. `Apple M3 Max`).
    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// Name of the active `wgpu` backend (e.g. `Metal`, `Vulkan`, `Dx12`).
    pub fn backend_name(&self) -> &str {
        &self.backend_name
    }

    /// Maximum single storage-buffer binding size in bytes supported by this GPU.
    pub fn max_storage_binding_bytes(&self) -> u64 {
        self.max_storage_binding
    }
}

/// One timed lever input event injected during GPU sequential simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuTimedInput {
    /// Tick index at which the lever change is applied (before `step(tick)`).
    pub tick: u32,
    /// Input lever index into [`SimdCircuit::input_positions`].
    pub input_index: u32,
    /// 32-lane bitmask (`bit lane = 1` => ON, `0` => OFF).
    pub lane_mask: u32,
}

impl GpuTimedInput {
    /// Broadcast a uniform lever state (`powered`) across all 32 lanes of every GPU thread.
    pub fn broadcast(tick: u32, input_index: u32, powered: bool) -> Self {
        Self {
            tick,
            input_index,
            lane_mask: if powered { u32::MAX } else { 0 },
        }
    }
}

/// Packed 32-lane mutated circuit variant word (one GPU thread = 32 distinct
/// repeater-delay & comparator-mode genomes simulated in lockstep!).
///
/// Each repeater node occupies 2 `u32` bit-planes (`delay_b0`, `delay_b1` encoding
/// delay allele `0..=3` => `1..=4` redstone ticks = `2, 4, 6, 8` game ticks),
/// and each comparator node occupies 1 `u32` (`subtract_mask`, bit = 1 for
/// `subtract`, 0 for `compare`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuVariantWord {
    /// Flat per-parameter `u32` masks of length `evaluator.variant_stride()`.
    params: Vec<u32>,
}

impl GpuVariantWord {
    /// Read-only view of the packed `u32` parameter bit-planes.
    pub fn as_slice(&self) -> &[u32] {
        &self.params
    }

    /// Create a default variant word where all 32 lanes inherit `evaluator`'s
    /// compiled baseline repeater delays and comparator modes.
    pub fn default_for(evaluator: &GpuSimdEvaluator) -> Self {
        Self {
            params: evaluator.default_variant_params.clone(),
        }
    }

    /// Override per-lane repeater delays (`1..=4` redstone ticks) for node
    /// `node_idx` across all 32 lanes in this word.
    pub fn set_repeater_delays(
        &mut self,
        evaluator: &GpuSimdEvaluator,
        node_idx: usize,
        delays_1_to_4: &[u8; 32],
    ) -> Result<(), String> {
        let Some(&off) = evaluator.node_variant_offset.get(node_idx) else {
            return Err(format!("node index {node_idx} out of bounds"));
        };
        if off == u16::MAX {
            return Err(format!("node {node_idx} is not a tunable repeater/comparator"));
        }
        if evaluator.node_kinds.get(node_idx).copied() != Some(KIND_REPEATER) {
            return Err(format!("node {node_idx} is not a repeater"));
        }
        let mut b0 = 0u32;
        let mut b1 = 0u32;
        for (lane, &d) in delays_1_to_4.iter().enumerate() {
            let allele = d.clamp(1, 4) - 1;
            if (allele & 1) != 0 {
                b0 |= 1u32 << lane;
            }
            if (allele & 2) != 0 {
                b1 |= 1u32 << lane;
            }
        }
        let idx = usize::from(off);
        self.params[idx] = b0;
        self.params[idx + 1] = b1;
        Ok(())
    }

    /// Override per-lane comparator subtract mode (`bit lane = 1` => subtract,
    /// `0` => compare) for node `node_idx` across all 32 lanes in this word.
    pub fn set_comparator_subtract_mask(
        &mut self,
        evaluator: &GpuSimdEvaluator,
        node_idx: usize,
        subtract_mask: u32,
    ) -> Result<(), String> {
        let Some(&off) = evaluator.node_variant_offset.get(node_idx) else {
            return Err(format!("node index {node_idx} out of bounds"));
        };
        if off == u16::MAX || evaluator.node_kinds.get(node_idx).copied() != Some(KIND_COMPARATOR) {
            return Err(format!("node {node_idx} is not a comparator"));
        }
        self.params[usize::from(off)] = subtract_mask;
        Ok(())
    }

    /// Pack an arbitrary slice of [`Genome`]s from `space` into
    /// `ceil(genomes.len() / 32)` 32-lane [`GpuVariantWord`]s.
    ///
    /// Unused lanes in the final word inherit the baseline circuit parameters.
    pub fn pack_genomes(
        evaluator: &GpuSimdEvaluator,
        space: &GeneSpace,
        genomes: &[Genome],
    ) -> Vec<Self> {
        if genomes.is_empty() {
            return Vec::new();
        }
        let gene_map: Vec<(usize, GeneKind, usize, usize)> = space
            .genes
            .iter()
            .enumerate()
            .filter_map(|(g_idx, gene)| {
                let nid = evaluator
                    .pos_to_node
                    .get(&Pos::new(gene.pos[0], gene.pos[1], gene.pos[2]))
                    .copied()? as usize;
                let off = evaluator.node_variant_offset[nid];
                if off == u16::MAX {
                    return None;
                }
                Some((g_idx, gene.kind, usize::from(off), gene.original))
            })
            .collect();

        let num_words = genomes.len().div_ceil(32);
        let mut out = Vec::with_capacity(num_words);
        for w in 0..num_words {
            let start = w * 32;
            let end = (start + 32).min(genomes.len());
            let active = end - start;
            let unused_mask = if active == 32 {
                0u32
            } else {
                !((1u32 << active) - 1)
            };
            let mut params = evaluator.default_variant_params.clone();
            for &(g_idx, kind, off, base_orig) in &gene_map {
                match kind {
                    GeneKind::RepeaterDelay => {
                        let base_a = base_orig.min(3);
                        let mut b0 = if (base_a & 1) != 0 { unused_mask } else { 0 };
                        let mut b1 = if (base_a & 2) != 0 { unused_mask } else { 0 };
                        for (lane, genome) in genomes[start..end].iter().enumerate() {
                            let a = genome
                                .alleles
                                .get(g_idx)
                                .copied()
                                .unwrap_or(base_a as u8)
                                .min(3);
                            if (a & 1) != 0 {
                                b0 |= 1u32 << lane;
                            }
                            if (a & 2) != 0 {
                                b1 |= 1u32 << lane;
                            }
                        }
                        params[off] = b0;
                        params[off + 1] = b1;
                    }
                    GeneKind::ComparatorMode => {
                        let mut sub = if base_orig != 0 { unused_mask } else { 0 };
                        for (lane, genome) in genomes[start..end].iter().enumerate() {
                            let a = genome
                                .alleles
                                .get(g_idx)
                                .copied()
                                .unwrap_or(base_orig as u8);
                            if a != 0 {
                                sub |= 1u32 << lane;
                            }
                        }
                        params[off] = sub;
                    }
                }
            }
            out.push(Self { params });
        }
        out
    }
}

/// Per-genome scenario scoring summary returned directly from the GPU GA kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuGaScore {
    /// Number of scenarios that passed every output & settle expectation.
    pub passed_scenarios: usize,
    /// Sum of exact settle ticks across all scenarios for this genome.
    pub total_settle_ticks: u64,
    /// Total simulated ticks executed across all scenarios for this thread.
    pub sim_ticks: u64,
}

#[derive(Clone, Copy)]
enum FlatCombOp {
    Or(u32, u32),
    AndNot(u32, u32),
    Not(u32),
}

struct CombData {
    ops: Option<Vec<FlatCombOp>>,
    output_slots: Vec<u32>,
    ssa_pipeline: Option<wgpu::ComputePipeline>,
}

struct CachedSsaBuffers {
    cap_words: usize,
    params_buf: wgpu::Buffer,
    inputs_buf: wgpu::Buffer,
    outputs_buf: wgpu::Buffer,
    readback_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

struct CachedSeqBuffers {
    cap_words: usize,
    cap_state_u32: usize,
    cap_variants_u32: usize,
    cap_schedule_u32: usize,
    cap_outputs_u32: usize,
    params_buf: wgpu::Buffer,
    variants_buf: wgpu::Buffer,
    schedule_buf: wgpu::Buffer,
    state_buf: wgpu::Buffer,
    outputs_buf: wgpu::Buffer,
    readback_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// GPU 32-lane bit-sliced redstone circuit evaluator (`wgpu` / Metal / Vulkan / DX12).
///
/// Compiles directly from a [`SimdCircuit`] into persistent GPU storage buffers
/// and executes 32 independent bit-sliced lanes per GPU thread for both
/// combinational and tick-accurate sequential simulation.
pub struct GpuSimdEvaluator {
    ctx: Arc<GpuContext>,
    num_nodes: usize,
    num_inputs: usize,
    num_outputs: usize,
    pure_digital: bool,
    input_nodes: Vec<u32>,
    output_nodes: Vec<u32>,
    pos_to_node: HashMap<Pos, u32>,
    node_kinds: Vec<u32>,
    node_variant_offset: Vec<u16>,
    variant_stride: usize,
    default_variant_params: Vec<u32>,
    // Persistent static GPU buffers for sequential & analog-comb kernels
    nodes_buf: wgpu::Buffer,
    edges_buf: wgpu::Buffer,
    fanouts_buf: wgpu::Buffer,
    // Optional buffers for general combinational fallback
    comb_ops_buf: Option<wgpu::Buffer>,
    comb_topo_buf: Option<wgpu::Buffer>,
    comb: Option<CombData>,
    ssa_cache: Mutex<Option<CachedSsaBuffers>>,
    seq_cache: Mutex<Option<CachedSeqBuffers>>,
}

impl GpuSimdEvaluator {
    /// Compile a [`SimdCircuit`] onto the process-wide shared GPU device.
    pub fn compile(circuit: &SimdCircuit) -> Result<Self, String> {
        Self::compile_with_context(GpuContext::shared()?, circuit)
    }

    /// Compile a [`SimdCircuit`] onto a specific [`GpuContext`].
    pub fn compile_with_context(
        ctx: Arc<GpuContext>,
        circuit: &SimdCircuit,
    ) -> Result<Self, String> {
        let nodes = circuit.nodes();
        let num_nodes = nodes.len();

        let mut pos_to_node = HashMap::with_capacity(num_nodes);
        for (i, n) in nodes.iter().enumerate() {
            pos_to_node.insert(n.pos, i as u32);
        }

        let mut input_nodes = Vec::with_capacity(circuit.num_inputs());
        for &p in circuit.input_positions() {
            let nid = circuit
                .node_at(p)
                .ok_or_else(|| format!("input lever at ({},{},{}) missing node", p.x, p.y, p.z))?;
            input_nodes.push(nid);
        }

        let mut output_nodes = Vec::with_capacity(circuit.num_outputs());
        for &p in circuit.output_positions() {
            let nid = circuit.node_at(p).ok_or_else(|| {
                format!(
                    "output probe at ({},{},{}) is not a gate node (wire/const probes not supported directly on GPU)",
                    p.x, p.y, p.z
                )
            })?;
            output_nodes.push(nid);
        }

        // Assign compact per-node variant parameter offsets for every repeater & comparator.
        let mut node_kinds = Vec::with_capacity(num_nodes);
        let mut node_variant_offset = vec![u16::MAX; num_nodes];
        let mut default_variant_params = Vec::new();
        let mut has_container = false;

        for (i, node) in nodes.iter().enumerate() {
            match node.kind {
                SimdNodeKind::Lever => node_kinds.push(KIND_LEVER),
                SimdNodeKind::Repeater { delay_ticks, .. } => {
                    node_kinds.push(KIND_REPEATER);
                    let off = default_variant_params.len();
                    if off + 2 <= usize::from(u16::MAX) {
                        node_variant_offset[i] = off as u16;
                        let allele = ((delay_ticks / 2).clamp(1, 4) - 1) as u32;
                        default_variant_params.push(if (allele & 1) != 0 { u32::MAX } else { 0 });
                        default_variant_params.push(if (allele & 2) != 0 { u32::MAX } else { 0 });
                    }
                }
                SimdNodeKind::Comparator {
                    subtract,
                    container_direct,
                    container_through,
                    ..
                } => {
                    node_kinds.push(KIND_COMPARATOR);
                    if container_direct.is_some() || container_through.is_some() {
                        has_container = true;
                    }
                    let off = default_variant_params.len();
                    if off < usize::from(u16::MAX) {
                        node_variant_offset[i] = off as u16;
                        default_variant_params.push(if subtract { u32::MAX } else { 0 });
                    }
                }
                SimdNodeKind::Torch => node_kinds.push(KIND_TORCH),
                SimdNodeKind::Lamp => node_kinds.push(KIND_LAMP),
            }
        }
        let variant_stride = default_variant_params.len();
        let pure_digital = circuit.is_pure_digital() && !has_container;

        // Flatten nodes (8 u32s/node), edges, and fanouts.
        let mut flat_nodes = Vec::with_capacity(num_nodes.max(1) * 8);
        let mut flat_edges: Vec<u32> = Vec::new();
        let mut flat_fanouts: Vec<u32> = Vec::new();

        for (i, node) in nodes.iter().enumerate() {
            let (kind, prioritize, def_sub, def_delay_idx, c_dir, c_thr) = match node.kind {
                SimdNodeKind::Lever => (KIND_LEVER, 0u32, 0u32, 0u32, 255u32, 255u32),
                SimdNodeKind::Repeater {
                    delay_ticks,
                    prioritize,
                } => {
                    let d_idx = u32::from((delay_ticks / 2).clamp(1, 4) - 1);
                    (
                        KIND_REPEATER,
                        u32::from(prioritize),
                        0u32,
                        d_idx,
                        255u32,
                        255u32,
                    )
                }
                SimdNodeKind::Comparator {
                    subtract,
                    prioritize,
                    container_direct,
                    container_through,
                } => (
                    KIND_COMPARATOR,
                    u32::from(prioritize),
                    u32::from(subtract),
                    0u32,
                    container_direct.map_or(255u32, u32::from),
                    container_through.map_or(255u32, u32::from),
                ),
                SimdNodeKind::Torch => (KIND_TORCH, 0u32, 0u32, 0u32, 255u32, 255u32),
                SimdNodeKind::Lamp => (KIND_LAMP, 0u32, 0u32, 0u32, 255u32, 255u32),
            };

            let w0 = (kind & 15)
                | (u32::from(node.init_output & 15) << 4)
                | (u32::from(node.rear_const & 15) << 8)
                | (u32::from(node.side_const & 15) << 12)
                | (prioritize << 16)
                | (def_sub << 17)
                | ((def_delay_idx & 3) << 18);
            let w1 = (c_dir & 255)
                | ((c_thr & 255) << 8)
                | (u32::from(node_variant_offset[i]) << 16);

            let r_start = flat_edges.len() as u32;
            for e in &node.rear_edges {
                flat_edges.push((e.src << 4) | u32::from(e.loss & 15));
            }
            let r_len = node.rear_edges.len() as u32;

            let s_start = flat_edges.len() as u32;
            for e in &node.side_edges {
                flat_edges.push((e.src << 4) | u32::from(e.loss & 15));
            }
            let s_len = node.side_edges.len() as u32;

            let f_start = flat_fanouts.len() as u32;
            flat_fanouts.extend_from_slice(&node.fanout);
            let f_len = node.fanout.len() as u32;

            flat_nodes.extend_from_slice(&[w0, w1, r_start, r_len, s_start, s_len, f_start, f_len]);
        }

        if flat_nodes.is_empty() {
            flat_nodes.resize(8, 0);
        }
        if flat_edges.is_empty() {
            flat_edges.push(0);
        }
        if flat_fanouts.is_empty() {
            flat_fanouts.push(0);
        }

        let nodes_buf = create_ro_u32_buffer(&ctx.device, &ctx.queue, "gpu_nodes", &flat_nodes);
        let edges_buf = create_ro_u32_buffer(&ctx.device, &ctx.queue, "gpu_edges", &flat_edges);
        let fanouts_buf =
            create_ro_u32_buffer(&ctx.device, &ctx.queue, "gpu_fanouts", &flat_fanouts);

        // Compile combinational DAG metadata + specialized SSA WGSL if acyclic & unlocked.
        let mut comb_ops_buf = None;
        let mut comb_topo_buf = None;
        let comb = if let Some(topo) = compute_combinational_topo(nodes) {
            let topo_nonempty = if topo.is_empty() { vec![0u32] } else { topo.clone() };
            comb_topo_buf = Some(create_ro_u32_buffer(
                &ctx.device,
                &ctx.queue,
                "gpu_comb_topo",
                &topo_nonempty,
            ));

            if pure_digital {
                let (ops, output_slots) =
                    lower_comb_ops(nodes, &input_nodes, &output_nodes, &topo);
                let ssa_pipeline = if ops.len() <= MAX_SSA_OPS {
                    Some(compile_ssa_pipeline(
                        &ctx,
                        input_nodes.len(),
                        &ops,
                        &output_slots,
                    ))
                } else {
                    let mut flat_ops = Vec::with_capacity(ops.len().max(1) * 3);
                    for &op in &ops {
                        match op {
                            FlatCombOp::Or(a, b) => flat_ops.extend_from_slice(&[0, a, b]),
                            FlatCombOp::AndNot(a, b) => flat_ops.extend_from_slice(&[1, a, b]),
                            FlatCombOp::Not(a) => flat_ops.extend_from_slice(&[2, a, 0]),
                        }
                    }
                    if flat_ops.is_empty() {
                        flat_ops.extend_from_slice(&[3, 0, 0]);
                    }
                    comb_ops_buf = Some(create_ro_u32_buffer(
                        &ctx.device,
                        &ctx.queue,
                        "gpu_comb_ops",
                        &flat_ops,
                    ));
                    None
                };
                Some(CombData {
                    ops: Some(ops),
                    output_slots,
                    ssa_pipeline,
                })
            } else {
                Some(CombData {
                    ops: None,
                    output_slots: Vec::new(),
                    ssa_pipeline: None,
                })
            }
        } else {
            None
        };

        Ok(Self {
            ctx,
            num_nodes,
            num_inputs: input_nodes.len(),
            num_outputs: output_nodes.len(),
            pure_digital,
            input_nodes,
            output_nodes,
            pos_to_node,
            node_kinds,
            node_variant_offset,
            variant_stride,
            default_variant_params,
            nodes_buf,
            edges_buf,
            fanouts_buf,
            comb_ops_buf,
            comb_topo_buf,
            comb,
            ssa_cache: Mutex::new(None),
            seq_cache: Mutex::new(None),
        })
    }

    /// Name of the active GPU hardware adapter.
    pub fn adapter_name(&self) -> &str {
        self.ctx.adapter_name()
    }

    /// Name of the active `wgpu` backend (`Metal`, `Vulkan`, `Dx12`, etc.).
    pub fn backend_name(&self) -> &str {
        self.ctx.backend_name()
    }

    /// Number of active compiled gate nodes.
    pub fn num_nodes(&self) -> usize {
        self.num_nodes
    }

    /// Number of declared input levers.
    pub fn num_inputs(&self) -> usize {
        self.num_inputs
    }

    /// Number of declared output probes.
    pub fn num_outputs(&self) -> usize {
        self.num_outputs
    }

    /// `true` iff every gate and signal uses the fast 1-bit digital path.
    pub fn is_pure_digital(&self) -> bool {
        self.pure_digital
    }

    /// `true` iff this circuit is acyclic with no side-locked repeaters.
    pub fn is_combinational(&self) -> bool {
        self.comb.is_some()
    }

    /// Number of `u32` parameter planes per 32-lane [`GpuVariantWord`].
    pub fn variant_stride(&self) -> usize {
        self.variant_stride
    }

    /// Evaluate `num_words * 32` distinct input vectors simultaneously on the
    /// GPU through a combinational circuit in a single Metal/WebGPU dispatch!
    ///
    /// - `input_words` is in Structure-of-Arrays (SoA) layout of length
    ///   `num_inputs * num_words`: `input_words[input_idx * num_words + word_idx]`
    ///   holds 32 bit-sliced input lanes for GPU thread `word_idx`.
    /// - Returns `Vec<u32>` of length `num_outputs * num_words` in SoA layout
    ///   where bit `lane` of `out[out_idx * num_words + word_idx]` is `1` iff
    ///   output `out_idx` is powered (`> 0`) in lane `lane`.
    pub fn eval_combinational_gpu(
        &self,
        input_words: &[u32],
        num_words: usize,
    ) -> Result<Vec<u32>, String> {
        self.eval_combinational_gpu_repeated(input_words, num_words, 1)
    }

    /// Same as [`Self::eval_combinational_gpu`], running `repeats` back-to-back
    /// compute passes in a single GPU command buffer submission (for measuring
    /// sustained GPU compute throughput amortized over host transfer).
    pub fn eval_combinational_gpu_repeated(
        &self,
        input_words: &[u32],
        num_words: usize,
        repeats: usize,
    ) -> Result<Vec<u32>, String> {
        let Some(ref comb) = self.comb else {
            return Err("circuit is not combinational; use eval_sequential_variants_gpu".into());
        };
        if num_words == 0 {
            return Ok(Vec::new());
        }
        let expected = self.num_inputs * num_words;
        if input_words.len() != expected {
            return Err(format!(
                "input_words length mismatch: expected {expected} ({} inputs * {num_words} words), got {}",
                self.num_inputs,
                input_words.len()
            ));
        }
        let repeats = repeats.max(1);

        if let Some(ref ssa_pipe) = comb.ssa_pipeline {
            return self.dispatch_comb_ssa(ssa_pipe, input_words, num_words, repeats);
        }

        if self.pure_digital {
            let ops = comb.ops.as_ref().expect("digital comb ops missing");
            let ops_buf = self
                .comb_ops_buf
                .as_ref()
                .expect("digital comb ops buffer missing");
            return self.dispatch_comb_digital_general(
                ops_buf,
                ops.len(),
                &comb.output_slots,
                input_words,
                num_words,
                repeats,
            );
        }

        self.dispatch_comb_analog(input_words, num_words, false, repeats)
    }

    /// Evaluate `num_words * 32` distinct input vectors through a combinational
    /// circuit, returning exact 4-bit bit-sliced analog strengths (`[b0, b1, b2, b3]`)
    /// for each `(output_idx, word_idx)` pair.
    pub fn eval_combinational_analog_gpu(
        &self,
        input_words: &[u32],
        num_words: usize,
    ) -> Result<Vec<[u32; 4]>, String> {
        if self.comb.is_none() {
            return Err("circuit is not combinational; use eval_sequential_variants_analog_gpu".into());
        }
        if num_words == 0 {
            return Ok(Vec::new());
        }
        let expected = self.num_inputs * num_words;
        if input_words.len() != expected {
            return Err(format!(
                "input_words length mismatch: expected {expected}, got {}",
                input_words.len()
            ));
        }
        let raw = self.dispatch_comb_analog(input_words, num_words, true, 1)?;
        let (chunks, rem) = raw.as_chunks::<4>();
        debug_assert!(rem.is_empty());
        Ok(chunks.to_vec())
    }

    /// Evaluate `variants.len() * 32` distinct mutated repeater-delay and/or
    /// comparator-mode circuit instances across `ticks` game ticks on the GPU!
    ///
    /// Each GPU thread simulates 32 bit-sliced lanes in lockstep with exact
    /// vanilla tick priorities, repeater delays `1..=4`, side-locking, pulse
    /// stretching, torch 2-tick inversion, lamp 0-tick ON / 4-tick OFF, and
    /// 4-bit analog comparator `compare`/`subtract`.
    ///
    /// Returns `Vec<u32>` of length `sample_outputs.len() * variants.len()` in
    /// SoA layout: `result[s_idx * variants.len() + word_idx]` has bit `lane`
    /// set iff output probe `sample_outputs[s_idx]` is powered (`> 0`) after
    /// `ticks` ticks.
    pub fn eval_sequential_variants_gpu(
        &self,
        variants: &[GpuVariantWord],
        timed_inputs: &[GpuTimedInput],
        ticks: usize,
        sample_outputs: &[usize],
    ) -> Result<Vec<u32>, String> {
        self.dispatch_sequential(variants, timed_inputs, ticks, sample_outputs, false, false)
    }

    /// Same as [`Self::eval_sequential_variants_gpu`], returning exact 4-bit
    /// bit-sliced analog outputs (`[b0, b1, b2, b3]`, `0..=15`) per sampled
    /// output and variant word.
    pub fn eval_sequential_variants_analog_gpu(
        &self,
        variants: &[GpuVariantWord],
        timed_inputs: &[GpuTimedInput],
        ticks: usize,
        sample_outputs: &[usize],
    ) -> Result<Vec<[u32; 4]>, String> {
        let raw = self.dispatch_sequential(
            variants,
            timed_inputs,
            ticks,
            sample_outputs,
            false,
            true,
        )?;
        let (chunks, rem) = raw.as_chunks::<4>();
        debug_assert!(rem.is_empty());
        Ok(chunks.to_vec())
    }

    /// Tick-by-tick GPU trace of `sample_outputs` across `0..ticks` ticks for
    /// `variants.len() * 32` distinct mutated circuit instances.
    ///
    /// Returns `Vec<u32>` of length `ticks * sample_outputs.len() * variants.len()`
    /// indexed as `((t * sample_outputs.len() + s_idx) * variants.len() + word_idx)`.
    pub fn eval_sequential_trace_gpu(
        &self,
        variants: &[GpuVariantWord],
        timed_inputs: &[GpuTimedInput],
        ticks: usize,
        sample_outputs: &[usize],
    ) -> Result<Vec<u32>, String> {
        self.dispatch_sequential(variants, timed_inputs, ticks, sample_outputs, true, false)
    }

    /// Evaluate `variants.len() * 32` genomes across all `scenarios` entirely on
    /// the GPU, computing exact scenario pass counts and per-lane settle ticks
    /// inside the Metal compute shader so only 4.125 bytes per genome are read
    /// back over the bus!
    ///
    /// Returns `(total_simulated_ticks, Vec<GpuGaScore>)` where the score vector
    /// has length `variants.len() * 32`.
    pub fn score_scenarios_gpu(
        &self,
        variants: &[GpuVariantWord],
        scenarios: &[SimdEvalScenario],
    ) -> Result<(u64, Vec<GpuGaScore>), String> {
        if variants.is_empty() {
            return Ok((0, Vec::new()));
        }
        self.validate_variants(variants)?;
        let schedule = self.pack_ga_schedule(scenarios)?;

        let stride = if self.pure_digital {
            DIG_STRIDE
        } else {
            ANA_STRIDE
        };
        let chunk_words = self.max_words_per_chunk(stride, 33);
        let total_words = variants.len();
        let mut total_ticks = 0u64;
        let mut scores = Vec::with_capacity(total_words * 32);

        let pipe = if self.pure_digital {
            &self.ctx.seq_ga_digital_pipe
        } else {
            &self.ctx.seq_ga_analog_pipe
        };

        let mut offset = 0usize;
        while offset < total_words {
            let end = (offset + chunk_words).min(total_words);
            let sub_variants = &variants[offset..end];
            let nw = sub_variants.len();
            let padded = nw.div_ceil(32) * 32;
            let state_u32 = padded * self.num_nodes.max(1) * stride;
            let out_u32 = nw * 33;

            let variants_soa = self.pack_variants_soa(sub_variants);
            let params: [u32; 8] = [
                nw as u32,
                self.num_nodes as u32,
                0,
                0,
                0,
                0,
                0,
                scenarios.len() as u32,
            ];

            let raw = self.run_main_dispatch(
                pipe,
                &self.nodes_buf,
                &self.fanouts_buf,
                &params,
                &variants_soa,
                &schedule,
                nw,
                state_u32,
                out_u32,
                1,
            )?;

            for w in 0..nw {
                let base = w * 33;
                let sim_ticks = u64::from(raw[base + 32]);
                total_ticks += sim_ticks * 32;
                for lane in 0..32 {
                    let packed = raw[base + lane];
                    let passed = ((packed >> 20) & 0xfff) as usize;
                    let settle_ticks = u64::from(packed & 0xfffff);
                    scores.push(GpuGaScore {
                        passed_scenarios: passed,
                        total_settle_ticks: settle_ticks,
                        sim_ticks,
                    });
                }
            }

            offset = end;
        }

        Ok((total_ticks, scores))
    }

    /// Evaluate `genomes` across all `scenarios` directly on the GPU without
    /// intermediate per-word `Vec` allocations (packs directly into flat SoA).
    pub fn score_genomes_gpu(
        &self,
        space: &GeneSpace,
        genomes: &[Genome],
        scenarios: &[SimdEvalScenario],
    ) -> Result<(u64, Vec<GpuGaScore>), String> {
        if genomes.is_empty() {
            return Ok((0, Vec::new()));
        }
        let schedule = self.pack_ga_schedule(scenarios)?;
        let num_words = genomes.len().div_ceil(32);
        let gene_map: Vec<(usize, GeneKind, usize, usize)> = space
            .genes
            .iter()
            .enumerate()
            .filter_map(|(g_idx, gene)| {
                let nid = self
                    .pos_to_node
                    .get(&Pos::new(gene.pos[0], gene.pos[1], gene.pos[2]))
                    .copied()? as usize;
                let off = self.node_variant_offset[nid];
                if off == u16::MAX {
                    return None;
                }
                Some((g_idx, gene.kind, usize::from(off), gene.original))
            })
            .collect();

        let stride = if self.pure_digital {
            DIG_STRIDE
        } else {
            ANA_STRIDE
        };
        let chunk_words = self.max_words_per_chunk(stride, 33);
        let pipe = if self.pure_digital {
            &self.ctx.seq_ga_digital_pipe
        } else {
            &self.ctx.seq_ga_analog_pipe
        };

        let mut total_ticks = 0u64;
        let mut scores = Vec::with_capacity(genomes.len());
        let mut w_off = 0usize;
        while w_off < num_words {
            let w_end = (w_off + chunk_words).min(num_words);
            let nw = w_end - w_off;
            let mut variants_soa = if self.variant_stride == 0 {
                vec![0u32]
            } else {
                let mut v = vec![0u32; self.variant_stride * nw];
                for (p, &def) in self.default_variant_params.iter().enumerate() {
                    if def != 0 {
                        v[p * nw..(p + 1) * nw].fill(def);
                    }
                }
                v
            };
            for local_w in 0..nw {
                let g_start = (w_off + local_w) * 32;
                let g_end = (g_start + 32).min(genomes.len());
                let active = g_end - g_start;
                let unused_mask = if active == 32 {
                    0u32
                } else {
                    !((1u32 << active) - 1)
                };
                for &(g_idx, kind, off, base_orig) in &gene_map {
                    match kind {
                        GeneKind::RepeaterDelay => {
                            let base_a = base_orig.min(3);
                            let mut b0 = if (base_a & 1) != 0 { unused_mask } else { 0 };
                            let mut b1 = if (base_a & 2) != 0 { unused_mask } else { 0 };
                            for (lane, genome) in genomes[g_start..g_end].iter().enumerate() {
                                let a = genome
                                    .alleles
                                    .get(g_idx)
                                    .copied()
                                    .unwrap_or(base_a as u8)
                                    .min(3);
                                if (a & 1) != 0 {
                                    b0 |= 1u32 << lane;
                                }
                                if (a & 2) != 0 {
                                    b1 |= 1u32 << lane;
                                }
                            }
                            variants_soa[off * nw + local_w] = b0;
                            variants_soa[(off + 1) * nw + local_w] = b1;
                        }
                        GeneKind::ComparatorMode => {
                            let mut sub = if base_orig != 0 { unused_mask } else { 0 };
                            for (lane, genome) in genomes[g_start..g_end].iter().enumerate() {
                                let a = genome
                                    .alleles
                                    .get(g_idx)
                                    .copied()
                                    .unwrap_or(base_orig as u8);
                                if a != 0 {
                                    sub |= 1u32 << lane;
                                }
                            }
                            variants_soa[off * nw + local_w] = sub;
                        }
                    }
                }
            }

            let padded = nw.div_ceil(32) * 32;
            let state_u32 = padded * self.num_nodes.max(1) * stride;
            let out_u32 = nw * 33;
            let params: [u32; 8] = [
                nw as u32,
                self.num_nodes as u32,
                0,
                0,
                0,
                0,
                0,
                scenarios.len() as u32,
            ];

            let raw = self.run_main_dispatch(
                pipe,
                &self.nodes_buf,
                &self.fanouts_buf,
                &params,
                &variants_soa,
                &schedule,
                nw,
                state_u32,
                out_u32,
                1,
            )?;

            for local_w in 0..nw {
                let base = local_w * 33;
                let sim_ticks = u64::from(raw[base + 32]);
                let g_start = (w_off + local_w) * 32;
                let active = (genomes.len() - g_start).min(32);
                total_ticks += sim_ticks * (active as u64);
                for lane in 0..active {
                    let packed = raw[base + lane];
                    scores.push(GpuGaScore {
                        passed_scenarios: ((packed >> 20) & 0xfff) as usize,
                        total_settle_ticks: u64::from(packed & 0xfffff),
                        sim_ticks,
                    });
                }
            }
            w_off = w_end;
        }
        Ok((total_ticks, scores))
    }

    fn pack_ga_schedule(&self, scenarios: &[SimdEvalScenario]) -> Result<Vec<u32>, String> {
        let mut schedule = Vec::new();
        for scen in scenarios {
            let mut sorted_in = scen.inputs.clone();
            sorted_in.sort_by_key(|a| a.tick);
            schedule.push(sorted_in.len() as u32);
            schedule.push(scen.settle_ticks as u32);
            schedule.push(u32::from(scen.require_settle));
            schedule.push(scen.expected_outputs.len() as u32);
            for ev in &sorted_in {
                let &lever_nid = self
                    .input_nodes
                    .get(ev.input_index)
                    .ok_or_else(|| format!("input_index {} out of bounds", ev.input_index))?;
                schedule.push(ev.tick as u32);
                schedule.push(lever_nid);
                schedule.push(if ev.powered { u32::MAX } else { 0 });
            }
            for exp in &scen.expected_outputs {
                let &out_nid = self
                    .output_nodes
                    .get(exp.output_index)
                    .ok_or_else(|| format!("output_index {} out of bounds", exp.output_index))?;
                schedule.push(out_nid);
                schedule.push(u32::from(exp.expected_on));
            }
        }
        if schedule.is_empty() {
            schedule.push(0);
        }
        Ok(schedule)
    }

    /// Convenience wrapper around [`evolve_gpu`] running a multi-generation
    /// genetic algorithm on this GPU evaluator.
    pub fn evolve_gpu(
        &self,
        space: &GeneSpace,
        scenarios: &[SimdEvalScenario],
        config: &EvolutionConfig,
    ) -> Result<EvolutionReport, String> {
        evolve_gpu(self, space, scenarios, config)
    }

    // -------------------------- Internal Dispatchers ------------------------

    fn validate_variants(&self, variants: &[GpuVariantWord]) -> Result<(), String> {
        for (i, v) in variants.iter().enumerate() {
            if v.params.len() != self.variant_stride {
                return Err(format!(
                    "variant word {i} has {} params, expected {}",
                    v.params.len(),
                    self.variant_stride
                ));
            }
        }
        Ok(())
    }

    fn pack_variants_soa(&self, variants: &[GpuVariantWord]) -> Vec<u32> {
        let nw = variants.len();
        if self.variant_stride == 0 {
            return vec![0u32];
        }
        let mut soa = vec![0u32; self.variant_stride * nw];
        for (w, v) in variants.iter().enumerate() {
            for (p, &word) in v.params.iter().enumerate() {
                soa[p * nw + w] = word;
            }
        }
        soa
    }

    fn max_words_per_chunk(&self, state_stride: usize, output_u32_per_word: usize) -> usize {
        let limit_bytes = (self.ctx.max_storage_binding as usize).min(256 * 1024 * 1024);
        let bytes_per_word_state = self.num_nodes.max(1) * state_stride * 4;
        let bytes_per_word_out = output_u32_per_word.max(1) * 4;
        let bytes_per_word_var = self.variant_stride.max(1) * 4;
        let worst = bytes_per_word_state
            .max(bytes_per_word_out)
            .max(bytes_per_word_var);
        let max_w = (limit_bytes / worst.max(4)).max(32);
        // Round down to a multiple of 32 words for clean AoSoA tile alignment.
        (max_w / 32).max(1) * 32
    }

    fn dispatch_comb_ssa(
        &self,
        pipe: &wgpu::ComputePipeline,
        input_words: &[u32],
        num_words: usize,
        repeats: usize,
    ) -> Result<Vec<u32>, String> {
        let mut guard = self
            .ssa_cache
            .lock()
            .map_err(|_| "GPU SSA buffer lock poisoned".to_string())?;
        let need_alloc = guard.as_ref().is_none_or(|b| b.cap_words < num_words);
        if need_alloc {
            let cap = num_words.max(64).next_power_of_two();
            let in_bytes = ((self.num_inputs.max(1) * cap) * 4) as u64;
            let out_bytes = ((self.num_outputs.max(1) * cap) * 4) as u64;

            let params_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_ssa_params"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let inputs_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_ssa_inputs"),
                size: in_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let outputs_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_ssa_outputs"),
                size: out_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let readback_buf = self.ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_ssa_readback"),
                size: out_bytes,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = self.ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mc_lab_ssa_bg"),
                layout: &self.ctx.ssa_bgl,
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
                        resource: outputs_buf.as_entire_binding(),
                    },
                ],
            });
            *guard = Some(CachedSsaBuffers {
                cap_words: cap,
                params_buf,
                inputs_buf,
                outputs_buf,
                readback_buf,
                bind_group,
            });
        }
        let bufs = guard.as_ref().unwrap();

        let params: [u32; 4] = [
            num_words as u32,
            self.num_inputs as u32,
            self.num_outputs as u32,
            0,
        ];
        self.ctx
            .queue
            .write_buffer(&bufs.params_buf, 0, bytemuck::cast_slice(&params));
        if !input_words.is_empty() {
            self.ctx
                .queue
                .write_buffer(&bufs.inputs_buf, 0, bytemuck::cast_slice(input_words));
        }

        let workgroups = (num_words as u32).div_ceil(WORKGROUP_SIZE);
        let out_u32 = self.num_outputs * num_words;
        let out_bytes = (out_u32 * 4) as u64;

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("mc_lab_ssa_enc"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("mc_lab_ssa_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &bufs.bind_group, &[]);
            for _ in 0..repeats {
                pass.dispatch_workgroups(workgroups, 1, 1);
            }
        }
        if out_bytes > 0 {
            encoder.copy_buffer_to_buffer(&bufs.outputs_buf, 0, &bufs.readback_buf, 0, out_bytes);
        }
        self.ctx.queue.submit(Some(encoder.finish()));

        readback_u32(&self.ctx.device, &bufs.readback_buf, out_bytes)
    }

    fn dispatch_comb_digital_general(
        &self,
        ops_buf: &wgpu::Buffer,
        num_ops: usize,
        output_slots: &[u32],
        input_words: &[u32],
        num_words: usize,
        repeats: usize,
    ) -> Result<Vec<u32>, String> {
        let total_slots = 2 + self.num_inputs + num_ops;
        let padded = num_words.div_ceil(32) * 32;
        let state_u32 = padded * total_slots;
        let out_u32 = self.num_outputs * num_words;
        let schedule = if output_slots.is_empty() {
            vec![0u32]
        } else {
            output_slots.to_vec()
        };
        let params: [u32; 8] = [
            num_words as u32,
            num_ops as u32,
            self.num_inputs as u32,
            self.num_outputs as u32,
            0,
            total_slots as u32,
            0,
            0,
        ];
        self.run_main_dispatch(
            &self.ctx.comb_digital_pipe,
            ops_buf,
            &self.fanouts_buf,
            &params,
            input_words,
            &schedule,
            num_words,
            state_u32,
            out_u32,
            repeats,
        )
    }

    fn dispatch_comb_analog(
        &self,
        input_words: &[u32],
        num_words: usize,
        return_analog: bool,
        repeats: usize,
    ) -> Result<Vec<u32>, String> {
        let topo_buf = self
            .comb_topo_buf
            .as_ref()
            .ok_or_else(|| "missing combinational topo buffer".to_string())?;
        let mut schedule = Vec::with_capacity(self.num_inputs + self.num_outputs);
        schedule.extend_from_slice(&self.input_nodes);
        schedule.extend_from_slice(&self.output_nodes);
        if schedule.is_empty() {
            schedule.push(0);
        }

        let padded = num_words.div_ceil(32) * 32;
        let state_u32 = padded * self.num_nodes.max(1) * ANA_STRIDE;
        let out_mult = if return_analog { 4 } else { 1 };
        let out_u32 = self.num_outputs * num_words * out_mult;
        let params: [u32; 8] = [
            num_words as u32,
            self.num_nodes as u32,
            self.num_inputs as u32,
            self.num_outputs as u32,
            u32::from(return_analog),
            0,
            0,
            0,
        ];
        self.run_main_dispatch(
            &self.ctx.comb_analog_pipe,
            &self.nodes_buf,
            topo_buf,
            &params,
            input_words,
            &schedule,
            num_words,
            state_u32,
            out_u32,
            repeats,
        )
    }

    fn dispatch_sequential(
        &self,
        variants: &[GpuVariantWord],
        timed_inputs: &[GpuTimedInput],
        ticks: usize,
        sample_outputs: &[usize],
        trace_mode: bool,
        return_analog: bool,
    ) -> Result<Vec<u32>, String> {
        if variants.is_empty() || sample_outputs.is_empty() {
            return Ok(Vec::new());
        }
        self.validate_variants(variants)?;

        let mut sorted_ev = timed_inputs.to_vec();
        sorted_ev.sort_by_key(|e| e.tick);
        let mut schedule = Vec::with_capacity(sorted_ev.len() * 3 + sample_outputs.len());
        for ev in &sorted_ev {
            let &lever_nid = self
                .input_nodes
                .get(ev.input_index as usize)
                .ok_or_else(|| format!("input_index {} out of bounds", ev.input_index))?;
            schedule.push(ev.tick);
            schedule.push(lever_nid);
            schedule.push(ev.lane_mask);
        }
        for &o_idx in sample_outputs {
            let &out_nid = self
                .output_nodes
                .get(o_idx)
                .ok_or_else(|| format!("sample_output {o_idx} out of bounds"))?;
            schedule.push(out_nid);
        }

        let use_analog = !self.pure_digital || return_analog;
        let stride = if use_analog { ANA_STRIDE } else { DIG_STRIDE };
        let pipe = if use_analog {
            &self.ctx.seq_analog_pipe
        } else {
            &self.ctx.seq_digital_pipe
        };

        let rows_per_word = if trace_mode {
            ticks * sample_outputs.len()
        } else {
            sample_outputs.len()
        };
        let words_per_item = if return_analog { 4 } else { 1 };
        let out_u32_per_word = rows_per_word * words_per_item;

        let total_words = variants.len();
        let chunk_words = self.max_words_per_chunk(stride, out_u32_per_word);

        // Fast path: single chunk avoids any de-interleaving copy.
        if total_words <= chunk_words {
            let nw = total_words;
            let padded = nw.div_ceil(32) * 32;
            let state_u32 = padded * self.num_nodes.max(1) * stride;
            let out_u32 = nw * out_u32_per_word;
            let variants_soa = self.pack_variants_soa(variants);
            let params: [u32; 8] = [
                nw as u32,
                self.num_nodes as u32,
                ticks as u32,
                sorted_ev.len() as u32,
                sample_outputs.len() as u32,
                u32::from(trace_mode),
                u32::from(return_analog),
                0,
            ];
            return self.run_main_dispatch(
                pipe,
                &self.nodes_buf,
                &self.fanouts_buf,
                &params,
                &variants_soa,
                &schedule,
                nw,
                state_u32,
                out_u32,
                1,
            );
        }

        // Multi-chunk path for giant populations exceeding single-binding limits.
        let mut combined = vec![0u32; rows_per_word * total_words * words_per_item];
        let mut offset = 0usize;
        while offset < total_words {
            let end = (offset + chunk_words).min(total_words);
            let sub_variants = &variants[offset..end];
            let nw = sub_variants.len();
            let padded = nw.div_ceil(32) * 32;
            let state_u32 = padded * self.num_nodes.max(1) * stride;
            let out_u32 = nw * out_u32_per_word;
            let variants_soa = self.pack_variants_soa(sub_variants);
            let params: [u32; 8] = [
                nw as u32,
                self.num_nodes as u32,
                ticks as u32,
                sorted_ev.len() as u32,
                sample_outputs.len() as u32,
                u32::from(trace_mode),
                u32::from(return_analog),
                0,
            ];
            let sub_out = self.run_main_dispatch(
                pipe,
                &self.nodes_buf,
                &self.fanouts_buf,
                &params,
                &variants_soa,
                &schedule,
                nw,
                state_u32,
                out_u32,
                1,
            )?;
            for row in 0..rows_per_word {
                let src_start = row * nw * words_per_item;
                let dst_start = (row * total_words + offset) * words_per_item;
                let len = nw * words_per_item;
                combined[dst_start..dst_start + len]
                    .copy_from_slice(&sub_out[src_start..src_start + len]);
            }
            offset = end;
        }
        Ok(combined)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_main_dispatch(
        &self,
        pipe: &wgpu::ComputePipeline,
        b1_nodes: &wgpu::Buffer,
        b3_fanouts: &wgpu::Buffer,
        params: &[u32; 8],
        variants_or_inputs: &[u32],
        schedule: &[u32],
        num_words: usize,
        state_u32: usize,
        out_u32: usize,
        repeats: usize,
    ) -> Result<Vec<u32>, String> {
        let var_slice = if variants_or_inputs.is_empty() {
            &[0u32][..]
        } else {
            variants_or_inputs
        };
        let sch_slice = if schedule.is_empty() {
            &[0u32][..]
        } else {
            schedule
        };
        let need_state = state_u32.max(1);
        let need_var = var_slice.len().max(1);
        let need_sch = sch_slice.len().max(1);
        let need_out = out_u32.max(1);

        let mut guard = self
            .seq_cache
            .lock()
            .map_err(|_| "GPU sequential buffer lock poisoned".to_string())?;

        // Check if we can reuse cached dynamic buffers (and default static bindings).
        let using_default_static = std::ptr::eq(b1_nodes, &self.nodes_buf)
            && std::ptr::eq(b3_fanouts, &self.fanouts_buf);
        let need_alloc = guard.as_ref().is_none_or(|b| {
            b.cap_words < num_words
                || b.cap_state_u32 < need_state
                || b.cap_variants_u32 < need_var
                || b.cap_schedule_u32 < need_sch
                || b.cap_outputs_u32 < need_out
        });

        if need_alloc {
            let cap_words = num_words.max(64).next_power_of_two();
            let cap_state = need_state.max(256).next_power_of_two();
            let cap_var = need_var.max(64).next_power_of_two();
            let cap_sch = need_sch.max(64).next_power_of_two();
            let cap_out = need_out.max(64).next_power_of_two();

            let dev = &self.ctx.device;
            let params_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_seq_params"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let variants_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_seq_variants"),
                size: (cap_var * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let schedule_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_seq_schedule"),
                size: (cap_sch * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let state_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_seq_state"),
                size: (cap_state * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let outputs_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_seq_outputs"),
                size: (cap_out * 4) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let readback_buf = dev.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mc_lab_seq_readback"),
                size: (cap_out * 4) as u64,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind_group = dev.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("mc_lab_seq_bg"),
                layout: &self.ctx.main_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params_buf.as_entire_binding(),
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
                        resource: self.fanouts_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: variants_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: schedule_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: state_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: outputs_buf.as_entire_binding(),
                    },
                ],
            });
            *guard = Some(CachedSeqBuffers {
                cap_words,
                cap_state_u32: cap_state,
                cap_variants_u32: cap_var,
                cap_schedule_u32: cap_sch,
                cap_outputs_u32: cap_out,
                params_buf,
                variants_buf,
                schedule_buf,
                state_buf,
                outputs_buf,
                readback_buf,
                bind_group,
            });
        }

        let bufs = guard.as_ref().unwrap();
        let alt_bg;
        let bg = if using_default_static {
            &bufs.bind_group
        } else {
            alt_bg = self
                .ctx
                .device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mc_lab_alt_bg"),
                    layout: &self.ctx.main_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: bufs.params_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: b1_nodes.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: self.edges_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: b3_fanouts.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: bufs.variants_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: bufs.schedule_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: bufs.state_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: bufs.outputs_buf.as_entire_binding(),
                        },
                    ],
                });
            &alt_bg
        };

        self.ctx
            .queue
            .write_buffer(&bufs.params_buf, 0, bytemuck::cast_slice(params));
        self.ctx
            .queue
            .write_buffer(&bufs.variants_buf, 0, bytemuck::cast_slice(var_slice));
        self.ctx
            .queue
            .write_buffer(&bufs.schedule_buf, 0, bytemuck::cast_slice(sch_slice));

        let workgroups = (num_words as u32).div_ceil(WORKGROUP_SIZE);
        let out_bytes = (out_u32 * 4) as u64;

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("mc_lab_main_enc"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("mc_lab_main_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, bg, &[]);
            for _ in 0..repeats.max(1) {
                pass.dispatch_workgroups(workgroups, 1, 1);
            }
        }
        if out_bytes > 0 {
            encoder.copy_buffer_to_buffer(&bufs.outputs_buf, 0, &bufs.readback_buf, 0, out_bytes);
        }
        self.ctx.queue.submit(Some(encoder.finish()));

        readback_u32(&self.ctx.device, &bufs.readback_buf, out_bytes)
    }
}

/// Run a multi-generation elitist genetic algorithm on the GPU using
/// [`GpuSimdEvaluator`], evaluating 32 mutated candidate genomes per GPU thread
/// and computing pass-masks and exact settle ticks directly inside the WGSL
/// compute shader!
pub fn evolve_gpu(
    evaluator: &GpuSimdEvaluator,
    space: &GeneSpace,
    scenarios: &[SimdEvalScenario],
    config: &EvolutionConfig,
) -> Result<EvolutionReport, String> {
    let t0 = Instant::now();
    let baseline_genome = space.baseline_genome();
    let mut cache: HashMap<Genome, CandidateScore> = HashMap::new();
    let mut total_evals = 0usize;
    let mut total_ticks = 0u64;

    let eval_batch = |batch: &[Genome],
                          cache: &mut HashMap<Genome, CandidateScore>,
                          total_evals: &mut usize,
                          total_ticks: &mut u64|
     -> Result<usize, String> {
        let mut seen = HashSet::new();
        let mut uncached: Vec<Genome> = Vec::new();
        for g in batch {
            if !cache.contains_key(g) && seen.insert(g.clone()) {
                uncached.push(g.clone());
            }
        }
        if uncached.is_empty() {
            return Ok(0);
        }
        let count = uncached.len();
        let (batch_ticks, gpu_scores) =
            evaluator.score_genomes_gpu(space, &uncached, scenarios)?;
        *total_evals += count;
        *total_ticks += batch_ticks;

        for (genome, gscore) in uncached.into_iter().zip(gpu_scores.into_iter().take(count)) {
            let mutations = space.mutations_from_base(&genome);
            let delay_sum = space.delay_sum(&genome);
            let fitness = compute_gpu_fitness(
                gscore.passed_scenarios,
                scenarios.len(),
                gscore.total_settle_ticks,
                mutations,
                delay_sum,
                config,
            );
            cache.insert(
                genome,
                CandidateScore {
                    fitness,
                    passed_scenarios: gscore.passed_scenarios,
                    total_scenarios: scenarios.len(),
                    total_settle_ticks: gscore.total_settle_ticks,
                    mutations_from_base: mutations,
                    delay_sum,
                },
            );
        }
        Ok(count)
    };

    eval_batch(
        std::slice::from_ref(&baseline_genome),
        &mut cache,
        &mut total_evals,
        &mut total_ticks,
    )?;
    let baseline_score = cache[&baseline_genome].clone();

    if space.is_empty() || config.generations == 0 {
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let secs = (elapsed_ms / 1000.0).max(1e-9);
        return Ok(EvolutionReport {
            gene_count: space.len(),
            generations_run: 0,
            total_evaluations: total_evals,
            total_ticks_simulated: total_ticks,
            elapsed_ms,
            evals_per_sec: total_evals as f64 / secs,
            aggregate_tps: total_ticks as f64 / secs,
            baseline: baseline_score.clone(),
            best: baseline_score,
            best_genome: baseline_genome,
            changes: Vec::new(),
            history: Vec::new(),
        });
    }

    let pop_size = config.population.max(4);
    let elitism = config.elitism.clamp(1, pop_size / 2);
    let eff_mut_rate = config
        .mutation_rate
        .max(1.25 / (space.len() as f64))
        .min(0.8);
    let mut rng = SplitMix64::new(config.seed);

    let mut population: Vec<Genome> = Vec::with_capacity(pop_size);
    population.push(baseline_genome.clone());
    let all_min = Genome {
        alleles: space
            .genes
            .iter()
            .map(|g| {
                if g.kind == GeneKind::RepeaterDelay {
                    0
                } else {
                    g.original as u8
                }
            })
            .collect(),
    };
    if all_min != baseline_genome {
        population.push(all_min);
    }
    while population.len() < pop_size {
        let mut g = baseline_genome.clone();
        let k_muts = if population.len() < pop_size / 2 {
            1 + rng.next_usize(3.min(space.len()))
        } else {
            1 + rng.next_usize(space.len())
        };
        for _ in 0..k_muts {
            let idx = rng.next_usize(space.len());
            mutate_gene(&mut g, idx, &space.genes[idx], &mut rng);
        }
        population.push(g);
    }

    let mut history = Vec::with_capacity(config.generations);
    let mut champion = baseline_genome.clone();
    let mut champion_score = baseline_score.clone();

    for gen in 0..config.generations {
        let unique_evaluated =
            eval_batch(&population, &mut cache, &mut total_evals, &mut total_ticks)?;

        population.sort_by(|a, b| cache[b].fitness.total_cmp(&cache[a].fitness));

        let top = &population[0];
        let top_score = &cache[top];
        if top_score.fitness > champion_score.fitness {
            champion = top.clone();
            champion_score = top_score.clone();
        }

        history.push(GenerationSummary {
            generation: gen,
            best_fitness: champion_score.fitness,
            best_passed: champion_score.passed_scenarios,
            total_scenarios: champion_score.total_scenarios,
            best_settle_ticks: champion_score.total_settle_ticks,
            best_mutations: champion_score.mutations_from_base,
            unique_evaluated,
        });

        if gen + 1 == config.generations {
            break;
        }

        let mut next_pop = Vec::with_capacity(pop_size);
        let mut elite_set = HashSet::with_capacity(elitism);
        elite_set.insert(champion.clone());
        next_pop.push(champion.clone());
        for elite in population.iter().take(elitism) {
            if next_pop.len() < elitism && elite_set.insert(elite.clone()) {
                next_pop.push(elite.clone());
            }
        }
        while next_pop.len() < pop_size {
            let p1 = tournament_select(&population, &cache, config.tournament_size, &mut rng);
            let mut child = if rng.next_f64() < config.crossover_rate {
                let p2 = tournament_select(&population, &cache, config.tournament_size, &mut rng);
                crossover(p1, p2, &mut rng)
            } else {
                p1.clone()
            };
            let mut mutated = false;
            for (idx, gene) in space.genes.iter().enumerate() {
                if rng.next_f64() < eff_mut_rate {
                    mutate_gene(&mut child, idx, gene, &mut rng);
                    mutated = true;
                }
            }
            if !mutated {
                let idx = rng.next_usize(space.len());
                mutate_gene(&mut child, idx, &space.genes[idx], &mut rng);
            }
            next_pop.push(child);
        }
        population = next_pop;
    }

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let secs = (elapsed_ms / 1000.0).max(1e-9);
    let changes = space.diff(&champion);

    Ok(EvolutionReport {
        gene_count: space.len(),
        generations_run: history.len(),
        total_evaluations: total_evals,
        total_ticks_simulated: total_ticks,
        elapsed_ms,
        evals_per_sec: total_evals as f64 / secs,
        aggregate_tps: total_ticks as f64 / secs,
        baseline: baseline_score,
        best: champion_score,
        best_genome: champion,
        changes,
        history,
    })
}

// ============================ Helper Functions =============================

fn create_ro_u32_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    data: &[u32],
) -> wgpu::Buffer {
    let bytes = bytemuck::cast_slice(data);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (bytes.len().max(4)) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buf, 0, bytes);
    buf
}

fn readback_u32(
    device: &wgpu::Device,
    readback_buf: &wgpu::Buffer,
    out_bytes: u64,
) -> Result<Vec<u32>, String> {
    if out_bytes == 0 {
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        return Ok(Vec::new());
    }
    let slice = readback_buf.slice(0..out_bytes);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .map_err(|_| "GPU readback callback dropped".to_string())?
        .map_err(|e| format!("GPU readback map failed: {e}"))?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("GPU mapped range failed: {e}"))?;
    let out: Vec<u32> = bytemuck::cast_slice(&mapped).to_vec();
    drop(mapped);
    readback_buf.unmap();
    Ok(out)
}

fn compute_combinational_topo(nodes: &[SimdNode]) -> Option<Vec<u32>> {
    for node in nodes {
        if matches!(node.kind, SimdNodeKind::Repeater { .. })
            && (!node.side_edges.is_empty() || node.side_const > 0)
        {
            return None;
        }
    }
    let n = nodes.len();
    let mut indeg = vec![0usize; n];
    for (i, node) in nodes.iter().enumerate() {
        let mut deps: Vec<u32> = node
            .rear_edges
            .iter()
            .chain(&node.side_edges)
            .map(|e| e.src)
            .collect();
        deps.sort_unstable();
        deps.dedup();
        indeg[i] = deps.len();
    }
    let mut q = VecDeque::new();
    for (i, &deg) in indeg.iter().enumerate() {
        if deg == 0 {
            q.push_back(i as u32);
        }
    }
    let mut topo = Vec::with_capacity(n);
    while let Some(u) = q.pop_front() {
        topo.push(u);
        for &v in &nodes[u as usize].fanout {
            indeg[v as usize] -= 1;
            if indeg[v as usize] == 0 {
                q.push_back(v);
            }
        }
    }
    if topo.len() == n {
        Some(topo)
    } else {
        None
    }
}

fn lower_comb_ops(
    nodes: &[SimdNode],
    input_nodes: &[u32],
    output_nodes: &[u32],
    topo: &[u32],
) -> (Vec<FlatCombOp>, Vec<u32>) {
    let inputs = input_nodes.len() as u32;
    let mut ops = Vec::new();
    let mut node_slot = vec![0u32; nodes.len()];

    for (i, node) in nodes.iter().enumerate() {
        if matches!(node.kind, SimdNodeKind::Lever) {
            node_slot[i] = u32::from(node.init_output > 0);
        }
    }
    for (i, &nid) in input_nodes.iter().enumerate() {
        node_slot[nid as usize] = 2 + i as u32;
    }

    let mut emit = |op: FlatCombOp| -> u32 {
        let slot = 2 + inputs + ops.len() as u32;
        ops.push(op);
        slot
    };

    let reduce_or = |floor: u8,
                     edges: &[SimdEdge],
                     node_slot: &[u32],
                     emit: &mut dyn FnMut(FlatCombOp) -> u32|
     -> u32 {
        if floor > 0 {
            return 1;
        }
        let mut acc = 0u32;
        for e in edges {
            let s = node_slot[e.src as usize];
            if s == 1 {
                return 1;
            }
            if s == 0 {
                continue;
            }
            acc = if acc == 0 {
                s
            } else if acc == s {
                acc
            } else {
                emit(FlatCombOp::Or(acc, s))
            };
        }
        acc
    };

    for &nid in topo {
        let node = &nodes[nid as usize];
        let slot = match node.kind {
            SimdNodeKind::Lever => node_slot[nid as usize],
            SimdNodeKind::Repeater { .. } | SimdNodeKind::Lamp => {
                reduce_or(node.rear_const, &node.rear_edges, &node_slot, &mut emit)
            }
            SimdNodeKind::Torch => {
                let r = reduce_or(node.rear_const, &node.rear_edges, &node_slot, &mut emit);
                if r == 0 {
                    1
                } else if r == 1 {
                    0
                } else {
                    emit(FlatCombOp::Not(r))
                }
            }
            SimdNodeKind::Comparator {
                subtract,
                container_direct,
                ..
            } => {
                let rear = if let Some(c) = container_direct {
                    u32::from(c > 0)
                } else {
                    reduce_or(node.rear_const, &node.rear_edges, &node_slot, &mut emit)
                };
                if !subtract {
                    rear
                } else {
                    let side =
                        reduce_or(node.side_const, &node.side_edges, &node_slot, &mut emit);
                    if rear == 0 || side == 1 {
                        0
                    } else if side == 0 {
                        rear
                    } else {
                        emit(FlatCombOp::AndNot(rear, side))
                    }
                }
            }
        };
        node_slot[nid as usize] = slot;
    }

    let output_slots = output_nodes
        .iter()
        .map(|&nid| node_slot[nid as usize])
        .collect();
    (ops, output_slots)
}

fn compile_ssa_pipeline(
    ctx: &GpuContext,
    num_inputs: usize,
    ops: &[FlatCombOp],
    output_slots: &[u32],
) -> wgpu::ComputePipeline {
    use std::fmt::Write;
    let mut src = String::with_capacity(512 + ops.len() * 32);
    let _ = writeln!(
        src,
        "@group(0) @binding(0) var<uniform> params: vec4<u32>;"
    );
    let _ = writeln!(
        src,
        "@group(0) @binding(1) var<storage, read> inputs: array<u32>;"
    );
    let _ = writeln!(
        src,
        "@group(0) @binding(2) var<storage, read_write> outputs: array<u32>;"
    );
    let _ = writeln!(src, "@compute @workgroup_size({WORKGROUP_SIZE})");
    let _ = writeln!(
        src,
        "fn comb_ssa_main(@builtin(global_invocation_id) gid: vec3<u32>) {{"
    );
    let _ = writeln!(src, "  let tid = gid.x;");
    let _ = writeln!(src, "  let nw = params.x;");
    let _ = writeln!(src, "  if (tid >= nw) {{ return; }}");
    let _ = writeln!(src, "  let s0 = 0u;");
    let _ = writeln!(src, "  let s1 = 0xffffffffu;");
    for i in 0..num_inputs {
        let slot = 2 + i;
        let _ = writeln!(src, "  let s{slot} = inputs[{i}u * nw + tid];");
    }
    let base = 2 + num_inputs;
    for (i, &op) in ops.iter().enumerate() {
        let dst = base + i;
        match op {
            FlatCombOp::Or(a, b) => {
                let _ = writeln!(src, "  let s{dst} = s{a} | s{b};");
            }
            FlatCombOp::AndNot(a, b) => {
                let _ = writeln!(src, "  let s{dst} = s{a} & (~s{b});");
            }
            FlatCombOp::Not(a) => {
                let _ = writeln!(src, "  let s{dst} = ~s{a};");
            }
        }
    }
    for (o, &slot) in output_slots.iter().enumerate() {
        let _ = writeln!(src, "  outputs[{o}u * nw + tid] = s{slot};");
    }
    let _ = writeln!(src, "}}");

    let module = ctx
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mc_lab_comb_ssa_wgsl"),
            source: wgpu::ShaderSource::Wgsl(src.into()),
        });
    let layout = ctx
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mc_lab_ssa_pl"),
            bind_group_layouts: &[Some(&ctx.ssa_bgl)],
            immediate_size: 0,
        });
    ctx.device
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("mc_lab_comb_ssa_pipe"),
            layout: Some(&layout),
            module: &module,
            entry_point: Some("comb_ssa_main"),
            compilation_options: Default::default(),
            cache: None,
        })
}

fn compute_gpu_fitness(
    passed: usize,
    total: usize,
    ticks_sum: u64,
    mutations: usize,
    delay_sum: u32,
    cfg: &EvolutionConfig,
) -> f64 {
    let pass_score = if total == 0 || passed == total {
        1_000_000.0
    } else {
        100_000.0 * (passed as f64 / total as f64)
    };
    pass_score
        - (ticks_sum as f64) * cfg.latency_weight
        - (mutations as f64) * cfg.parsimony_weight
        - f64::from(delay_sum) * 0.1
}

fn tournament_select<'a>(
    pop: &'a [Genome],
    cache: &HashMap<Genome, CandidateScore>,
    k: usize,
    rng: &mut SplitMix64,
) -> &'a Genome {
    let k = k.max(1).min(pop.len());
    let mut best = &pop[rng.next_usize(pop.len())];
    let mut best_fit = cache[best].fitness;
    for _ in 1..k {
        let cand = &pop[rng.next_usize(pop.len())];
        let fit = cache[cand].fitness;
        if fit > best_fit {
            best = cand;
            best_fit = fit;
        }
    }
    best
}

fn crossover(a: &Genome, b: &Genome, rng: &mut SplitMix64) -> Genome {
    let alleles = a
        .alleles
        .iter()
        .zip(b.alleles.iter())
        .map(|(&ga, &gb)| if rng.next_u64() & 1 == 0 { ga } else { gb })
        .collect();
    Genome { alleles }
}

fn mutate_gene(genome: &mut Genome, idx: usize, gene: &Gene, rng: &mut SplitMix64) {
    let n = gene.variants.len();
    if n <= 1 {
        return;
    }
    let cur = usize::from(genome.alleles[idx]);
    let next = if gene.kind == GeneKind::RepeaterDelay && (rng.next_u64() & 1 == 0) {
        if cur == 0 {
            1
        } else if cur + 1 >= n {
            n - 2
        } else if rng.next_u64() & 1 == 0 {
            cur - 1
        } else {
            cur + 1
        }
    } else {
        let mut pick = rng.next_usize(n - 1);
        if pick >= cur {
            pick += 1;
        }
        pick
    };
    genome.alleles[idx] = next as u8;
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

/// Extract a single `0..=15` analog lane (`0..32`) from a 4-bit bit-sliced GPU output `[u32; 4]`.
#[inline]
pub fn gpu_bit_u4_extract_lane(a: [u32; 4], lane: usize) -> u8 {
    debug_assert!(lane < 32);
    let b0 = ((a[0] >> lane) & 1) as u8;
    let b1 = ((a[1] >> lane) & 1) as u8;
    let b2 = ((a[2] >> lane) & 1) as u8;
    let b3 = ((a[3] >> lane) & 1) as u8;
    b0 | (b1 << 1) | (b2 << 2) | (b3 << 3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evolve::{SimdOutputExpectation, SimdTimedInput};
    use mc_tick::{intern_companions, register_all, Bounds, Simulation};

    fn make_sim(max_x: i32, max_y: i32, max_z: i32) -> Simulation {
        Simulation::new(Bounds::new(
            Pos::new(0, 0, 0),
            Pos::new(max_x, max_y, max_z),
        ))
    }

    fn finalize_sim(sim: &mut Simulation) {
        intern_companions(sim.registry_mut());
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all(sim.registry_mut(), &mut table);
        *sim.behaviours_mut() = table;
        sim.discard_recording();
    }

    fn make_combinational_logic_rig() -> (Simulation, Vec<Pos>, Vec<Pos>) {
        let mut sim = make_sim(14, 3, 12);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let torch = sim
            .registry_mut()
            .intern("minecraft:redstone_wall_torch[facing=east,lit=true]")
            .unwrap();
        let wire = sim
            .registry_mut()
            .intern("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);

        for x in 0..=13 {
            for z in 0..=11 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        let inputs = vec![
            Pos::new(1, 1, 1),
            Pos::new(1, 1, 3),
            Pos::new(1, 1, 5),
            Pos::new(1, 1, 7),
            Pos::new(1, 1, 9),
            Pos::new(1, 1, 11),
        ];
        for &p in &inputs {
            sim.world_mut().set(p, lever);
        }

        // Output 0: AND(A, B)
        sim.place_block(Pos::new(2, 1, 1), rep);
        sim.place_block(Pos::new(3, 1, 1), stone);
        sim.place_block(Pos::new(4, 1, 1), torch);
        sim.place_block(Pos::new(2, 1, 3), rep);
        sim.place_block(Pos::new(3, 1, 3), stone);
        sim.place_block(Pos::new(4, 1, 3), torch);
        for z in 1..=3 {
            sim.place_block(Pos::new(5, 1, z), wire);
        }
        sim.place_block(Pos::new(6, 1, 2), rep);
        sim.place_block(Pos::new(7, 1, 2), stone);
        sim.place_block(Pos::new(8, 1, 2), torch);
        sim.place_block(Pos::new(9, 1, 2), lamp);

        // Output 1: OR(C, D)
        sim.place_block(Pos::new(2, 1, 5), rep);
        sim.place_block(Pos::new(2, 1, 7), rep);
        for z in 5..=7 {
            sim.place_block(Pos::new(3, 1, z), wire);
        }
        sim.place_block(Pos::new(4, 1, 6), rep);
        sim.place_block(Pos::new(5, 1, 6), lamp);

        // Output 2: NOT(E) OR F
        sim.place_block(Pos::new(2, 1, 9), rep);
        sim.place_block(Pos::new(3, 1, 9), stone);
        sim.place_block(Pos::new(4, 1, 9), torch);
        sim.place_block(Pos::new(2, 1, 11), rep);
        sim.place_block(Pos::new(3, 1, 11), rep);
        sim.place_block(Pos::new(4, 1, 11), rep);
        for z in 9..=11 {
            sim.place_block(Pos::new(5, 1, z), wire);
        }
        sim.place_block(Pos::new(6, 1, 10), rep);
        sim.place_block(Pos::new(7, 1, 10), lamp);

        sim.run_until_quiescent(40);
        let outputs = vec![Pos::new(9, 1, 2), Pos::new(5, 1, 6), Pos::new(7, 1, 10)];
        (sim, inputs, outputs)
    }

    #[test]
    fn gpu_combinational_64_truth_table_matches_cpu_simd_and_mc_tick() {
        let (base_sim, inputs, outputs) = make_combinational_logic_rig();
        let circuit = SimdCircuit::compile(&base_sim, &inputs, &outputs).unwrap();
        let gpu = GpuSimdEvaluator::compile(&circuit).unwrap();
        assert!(gpu.is_pure_digital());
        assert!(gpu.is_combinational());

        // Pack all 64 truth-table vectors into 2 u32 words per input (SoA layout).
        let mut in64 = [0u64; 6];
        for vec_idx in 0..64usize {
            for (bit, slot) in in64.iter_mut().enumerate() {
                if ((vec_idx >> bit) & 1) != 0 {
                    *slot |= 1u64 << vec_idx;
                }
            }
        }
        let mut cpu_out64 = [0u64; 3];
        circuit
            .eval_combinational_64(&in64, &mut cpu_out64)
            .unwrap();

        let num_words = 2usize;
        let mut gpu_in = vec![0u32; 6 * num_words];
        for i in 0..6 {
            gpu_in[i * num_words] = in64[i] as u32;
            gpu_in[i * num_words + 1] = (in64[i] >> 32) as u32;
        }
        let gpu_out = gpu.eval_combinational_gpu(&gpu_in, num_words).unwrap();

        // Check 100% bit-exact parity with CPU SimdCircuit AND vanilla mc-tick!
        let cp = base_sim.checkpoint();
        let mut sim = base_sim;
        for o in 0..3 {
            let gpu_u64 = u64::from(gpu_out[o * num_words])
                | (u64::from(gpu_out[o * num_words + 1]) << 32);
            assert_eq!(gpu_u64, cpu_out64[o], "GPU vs CPU SIMD mismatch on output {o}");
        }
        for vec_idx in 0..64usize {
            sim.restore(&cp);
            for (bit, &pos) in inputs.iter().enumerate() {
                if ((vec_idx >> bit) & 1) != 0 {
                    sim.use_block(pos);
                }
            }
            sim.run_until_quiescent(40);
            for (o, &pos) in outputs.iter().enumerate() {
                let mc_lit = sim
                    .registry()
                    .descriptor(sim.world().get(pos))
                    .unwrap()
                    .contains("lit=true");
                let word = vec_idx / 32;
                let lane = vec_idx % 32;
                let gpu_lit = ((gpu_out[o * num_words + word] >> lane) & 1) != 0;
                assert_eq!(
                    gpu_lit, mc_lit,
                    "GPU vs mc-tick mismatch at vec={vec_idx:06b} output={o}"
                );
            }
        }
    }

    #[test]
    fn gpu_sequential_1024_mutated_variants_match_cpu_simd_and_mc_tick_every_tick() {
        // 4-repeater chain with lever -> 4 repeaters -> lamp (tests delays 1..=4,
        // pulse stretching when lever drops at tick 5, and lamp 0-tick ON / 4-tick OFF!).
        let mut sim = make_sim(8, 2, 2);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 1..=6 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        for x in 2..=5 {
            sim.world_mut().set(Pos::new(x, 1, 1), rep);
        }
        sim.world_mut().set(Pos::new(6, 1, 1), lamp);
        sim.run_until_quiescent(10);

        let space = GeneSpace::discover(&sim, false);
        assert_eq!(space.len(), 4);
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        let circuit =
            SimdCircuit::compile(&sim, &[Pos::new(1, 1, 1)], &[Pos::new(6, 1, 1)]).unwrap();
        let gpu = GpuSimdEvaluator::compile(&circuit).unwrap();

        // 1,024 mutated repeater-delay variants (covers all 256 combinations 4x with varied permutations).
        let num_variants = 1024usize;
        let genomes: Vec<Genome> = (0..num_variants)
            .map(|k| Genome {
                alleles: vec![
                    (k & 3) as u8,
                    ((k >> 2) & 3) as u8,
                    ((k >> 4) & 3) as u8,
                    (((k >> 6) ^ (k >> 8)) & 3) as u8,
                ],
            })
            .collect();

        let variant_words = GpuVariantWord::pack_genomes(&gpu, &space, &genomes);
        assert_eq!(variant_words.len(), 32);

        let timed = vec![
            GpuTimedInput::broadcast(0, 0, true),
            GpuTimedInput::broadcast(5, 0, false),
        ];
        let ticks = 45usize;
        let gpu_trace = gpu
            .eval_sequential_trace_gpu(&variant_words, &timed, ticks, &[0])
            .unwrap();
        let gpu_final = gpu
            .eval_sequential_variants_gpu(&variant_words, &timed, ticks, &[0])
            .unwrap();

        // 1) Verify all 1,024 variants x 45 ticks against CPU 64-lane SimdSeqState!
        let nw = variant_words.len();
        let mut cpu_state = circuit.new_seq_state();
        for chunk_idx in 0..(num_variants / 64) {
            let g_start = chunk_idx * 64;
            cpu_state.reset(&circuit);
            cpu_state.load_genomes(&circuit, &space, &genomes[g_start..g_start + 64]);
            cpu_state.set_input_mask(&circuit, 0, !0u64);
            for t in 0..ticks {
                if t == 5 {
                    cpu_state.set_input_mask(&circuit, 0, 0u64);
                }
                cpu_state.step(&circuit);
                let cpu_mask = cpu_state.output_mask(&circuit, 0);
                let w0 = chunk_idx * 2;
                let w1 = w0 + 1;
                let gpu_mask = u64::from(gpu_trace[t * nw + w0])
                    | (u64::from(gpu_trace[t * nw + w1]) << 32);
                assert_eq!(
                    gpu_mask, cpu_mask,
                    "GPU vs CPU SIMD trace mismatch at chunk={chunk_idx} tick={t}"
                );
            }
            let cpu_last = cpu_state.output_mask(&circuit, 0);
            let w0 = chunk_idx * 2;
            let gpu_last =
                u64::from(gpu_final[w0]) | (u64::from(gpu_final[w0 + 1]) << 32);
            assert_eq!(gpu_last, cpu_last, "GPU final output mismatch at chunk={chunk_idx}");
        }

        // 2) Cross-verify 64 distinct genomes across every tick 0..45 against vanilla mc-tick!
        let base_cp = sim.checkpoint();
        for (idx, genome) in genomes.iter().take(64).enumerate() {
            sim.restore(&base_cp);
            space.apply_resolved(&mut sim, &resolved, genome);
            sim.use_block(Pos::new(1, 1, 1));
            for t in 0..ticks {
                if t == 5 {
                    sim.use_block(Pos::new(1, 1, 1));
                }
                sim.step();
                let mc_lit = sim
                    .registry()
                    .descriptor(sim.world().get(Pos::new(6, 1, 1)))
                    .unwrap()
                    .contains("lit=true");
                let w = idx / 32;
                let lane = idx % 32;
                let gpu_lit = ((gpu_trace[t * nw + w] >> lane) & 1) != 0;
                assert_eq!(
                    gpu_lit, mc_lit,
                    "GPU vs mc-tick mismatch at genome={idx} alleles={:?} tick={t}",
                    genome.alleles
                );
            }
        }
    }

    #[test]
    fn gpu_analog_4bit_comparator_compare_and_subtract_match_cpu_and_mc_tick() {
        let mut sim = make_sim(8, 2, 7);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let wire = sim
            .registry_mut()
            .intern("minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]")
            .unwrap();
        let cmp = sim
            .registry_mut()
            .intern("minecraft:comparator[facing=west,mode=compare,powered=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 0..=7 {
            for z in 0..=6 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        let rear_lever = Pos::new(1, 1, 2);
        let side_hi = Pos::new(5, 1, 0);
        let side_lo = Pos::new(5, 1, 6);
        let cmp_pos = Pos::new(5, 1, 2);

        sim.world_mut().set(rear_lever, lever);
        for x in 2..=4 {
            sim.world_mut().set(Pos::new(x, 1, 2), wire);
        }
        sim.world_mut().set(cmp_pos, cmp);
        sim.world_mut().set(Pos::new(6, 1, 2), wire);
        sim.world_mut().set(side_hi, lever);
        sim.world_mut().set(Pos::new(5, 1, 1), wire);
        sim.world_mut().set(side_lo, lever);
        for z in 3..=5 {
            sim.world_mut().set(Pos::new(5, 1, z), wire);
        }
        sim.run_until_quiescent(10);

        let space = GeneSpace::discover(&sim, true);
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        let circuit =
            SimdCircuit::compile(&sim, &[rear_lever, side_hi, side_lo], &[cmp_pos]).unwrap();
        let gpu = GpuSimdEvaluator::compile(&circuit).unwrap();
        assert!(!gpu.is_pure_digital());

        // Test 1) Combinational 4-bit analog path (compare mode, 8 input combinations)
        let mut comb_in = [0u32; 3];
        for lane in 0..8usize {
            for (bit, slot) in comb_in.iter_mut().enumerate() {
                if ((lane >> bit) & 1) != 0 {
                    *slot |= 1u32 << lane;
                }
            }
        }
        let gpu_comb_ana = gpu.eval_combinational_analog_gpu(&comb_in, 1).unwrap();

        // Test 2) Sequential 4-bit analog path: 16 lanes = 8 inputs x {compare, subtract}
        let mut variant = GpuVariantWord::default_for(&gpu);
        let mut sub_mask = 0u32;
        let mut in_masks = [0u32; 3];
        for lane in 0..16usize {
            if ((lane >> 3) & 1) != 0 {
                sub_mask |= 1u32 << lane;
            }
            for (bit, slot) in in_masks.iter_mut().enumerate() {
                if ((lane >> bit) & 1) != 0 {
                    *slot |= 1u32 << lane;
                }
            }
        }
        let cmp_nid = circuit.node_at(cmp_pos).unwrap() as usize;
        variant
            .set_comparator_subtract_mask(&gpu, cmp_nid, sub_mask)
            .unwrap();
        let timed: Vec<GpuTimedInput> = (0..3)
            .map(|i| GpuTimedInput {
                tick: 0,
                input_index: i as u32,
                lane_mask: in_masks[i],
            })
            .collect();
        let gpu_seq_ana = gpu
            .eval_sequential_variants_analog_gpu(&[variant], &timed, 20, &[0])
            .unwrap();

        let base_cp = sim.checkpoint();
        for lane in 0..16usize {
            let mode_sub = ((lane >> 3) & 1) != 0;
            sim.restore(&base_cp);
            space.apply_resolved(
                &mut sim,
                &resolved,
                &Genome {
                    alleles: vec![u8::from(mode_sub)],
                },
            );
            for (bit, &lp) in [rear_lever, side_hi, side_lo].iter().enumerate() {
                if ((lane >> bit) & 1) != 0 {
                    sim.use_block(lp);
                }
            }
            sim.run_until_quiescent(20);
            let mc_out = sim.comparator_outputs().get(&cmp_pos).copied().unwrap_or(0);
            let gpu_out = gpu_bit_u4_extract_lane(gpu_seq_ana[0], lane);
            assert_eq!(
                gpu_out, mc_out,
                "GPU analog sequential comparator mismatch at lane={lane} sub={mode_sub}"
            );
            if !mode_sub {
                let gpu_comb_val = gpu_bit_u4_extract_lane(gpu_comb_ana[0], lane);
                assert_eq!(
                    gpu_comb_val, mc_out,
                    "GPU analog combinational comparator mismatch at lane={lane}"
                );
            }
        }
    }

    #[test]
    fn gpu_repeater_side_lock_latch_matches_mc_tick_every_tick() {
        let mut sim = make_sim(5, 2, 4);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let data_rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let lock_rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=north,locked=false,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 0..=4 {
            for z in 0..=3 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        let data_lever = Pos::new(1, 1, 2);
        let lock_lever = Pos::new(2, 1, 0);
        let lamp_pos = Pos::new(3, 1, 2);
        sim.world_mut().set(data_lever, lever);
        sim.world_mut().set(Pos::new(2, 1, 2), data_rep);
        sim.world_mut().set(lamp_pos, lamp);
        sim.world_mut().set(lock_lever, lever);
        sim.world_mut().set(Pos::new(2, 1, 1), lock_rep);
        sim.run_until_quiescent(10);

        let circuit = SimdCircuit::compile(&sim, &[data_lever, lock_lever], &[lamp_pos]).unwrap();
        let gpu = GpuSimdEvaluator::compile(&circuit).unwrap();
        assert!(!gpu.is_combinational());

        let variant = GpuVariantWord::default_for(&gpu);
        let timed = vec![
            GpuTimedInput::broadcast(0, 0, true),
            GpuTimedInput::broadcast(4, 1, true),
            GpuTimedInput::broadcast(8, 0, false),
            GpuTimedInput::broadcast(14, 1, false),
        ];
        let gpu_trace = gpu
            .eval_sequential_trace_gpu(&[variant], &timed, 24, &[0])
            .unwrap();

        for (t, &mask) in gpu_trace.iter().enumerate() {
            match t {
                0 => sim.use_block(data_lever),
                4 => sim.use_block(lock_lever),
                8 => sim.use_block(data_lever),
                14 => sim.use_block(lock_lever),
                _ => {}
            }
            sim.step();
            let mc_lit = sim
                .registry()
                .descriptor(sim.world().get(lamp_pos))
                .unwrap()
                .contains("lit=true");
            let gpu_lit = (mask & 1) != 0;
            assert_eq!(gpu_lit, mc_lit, "GPU repeater lock latch mismatch at tick={t}");
            // All 32 lanes received identical broadcast stimuli.
            assert_eq!(mask, if mc_lit { u32::MAX } else { 0 });
        }
    }

    #[test]
    fn evolve_gpu_tightens_and_repairs_repeater_chain_verified_on_mc_tick() {
        let mut sim = make_sim(8, 2, 2);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep4 = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=4,facing=west,locked=false,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        finalize_sim(&mut sim);
        for x in 1..=6 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        for x in 2..=5 {
            sim.world_mut().set(Pos::new(x, 1, 1), rep4);
        }
        sim.world_mut().set(Pos::new(6, 1, 1), lamp);

        let space = GeneSpace::discover(&sim, false);
        let circuit =
            SimdCircuit::compile(&sim, &[Pos::new(1, 1, 1)], &[Pos::new(6, 1, 1)]).unwrap();
        let gpu = GpuSimdEvaluator::compile(&circuit).unwrap();

        let scen = SimdEvalScenario {
            inputs: vec![SimdTimedInput {
                tick: 0,
                input_index: 0,
                powered: true,
            }],
            settle_ticks: 14,
            require_settle: true,
            expected_outputs: vec![SimdOutputExpectation {
                output_index: 0,
                expected_on: true,
            }],
        };

        let cfg = EvolutionConfig {
            population: 128,
            generations: 8,
            ..EvolutionConfig::default()
        };
        let report = gpu.evolve_gpu(&space, &[scen], &cfg).unwrap();
        assert!(!report.baseline.all_passed());
        assert!(report.best.all_passed());
        assert_eq!(report.best.delay_sum, 4, "all 4 repeaters tightened to delay=1");

        // Cross-verify GPU-evolved champion on vanilla mc-tick!
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        space.apply_resolved(&mut sim, &resolved, &report.best_genome);
        sim.use_block(Pos::new(1, 1, 1));
        let stop = sim.run_until_quiescent(14);
        assert_eq!(stop, mc_tick::StopReason::Quiescent);
        assert!(sim
            .registry()
            .descriptor(sim.world().get(Pos::new(6, 1, 1)))
            .unwrap()
            .contains("lit=true"));
    }
}
