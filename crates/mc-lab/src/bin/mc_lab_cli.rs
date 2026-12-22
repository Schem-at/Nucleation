//! JSONL worker & CLI bridge for `mc-lab` (Python / PyTorch / JAX ML-GA integration).
//!
//! Supports both single-shot invocations (`mc-lab-cli info`, `mc-lab-cli eval_batch`,
//! `mc-lab-cli evolve_structural`, `mc-lab-cli fuzz_seeds`) and a persistent
//! `--serve` JSONL worker loop over `stdin`/`stdout` so external ML/GA loops
//! incur zero process startup overhead and reuse GPU compute contexts.

#![forbid(unsafe_code)]

use std::io::{self, BufRead, Write};
use std::time::Instant;

use mc_lab::check::{
    CheckSet, FnCheck, ItemConservation, MustSettle, NoEscapedItems, NoLingeringItems, NoRefusal,
    ReturnToBaseline,
};
use mc_lab::evolve::{
    GeneSpace, Genome, PooledPopulationEvaluator, SimdOutputExpectation, SimdTimedInput,
};
use mc_lab::mass_fuzz::{MassFuzzConfig, MassFuzzer};
use mc_lab::scenario::Scenario;
use mc_lab::simd_batch::{SimdCircuit, SimdSeqBatch256};
use mc_lab::structural::{StructuralConfig, StructuralEvolutionEngine};
use mc_tick::inventory::{Inventory, ItemStack};
use mc_tick::{intern_companions, register_all_at, Bounds, Pos, Simulation, StateId};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Deserialize)]
struct BlockEntry {
    pos: [i32; 3],
    state: String,
}

#[derive(Debug, Clone, Deserialize)]
struct BoundsSpec {
    min: [i32; 3],
    max: [i32; 3],
}

#[derive(Debug, Clone, Deserialize)]
struct ItemStackSpec {
    slot: u8,
    id: String,
    #[serde(default = "default_one_u8")]
    count: u8,
}

fn default_one_u8() -> u8 {
    1
}

#[derive(Debug, Clone, Deserialize)]
struct InventorySpec {
    pos: [i32; 3],
    #[serde(default = "default_inv_slots")]
    slots: u32,
    #[serde(default)]
    stacks: Vec<ItemStackSpec>,
    #[serde(default)]
    blocked_slots: u16,
    #[serde(default)]
    ticker: bool,
}

fn default_inv_slots() -> u32 {
    9
}

#[derive(Debug, Clone, Deserialize)]
struct CircuitSpec {
    blocks: Vec<BlockEntry>,
    #[serde(default)]
    bounds: Option<BoundsSpec>,
    #[serde(default)]
    origin: [i32; 3],
    #[serde(default)]
    inventories: Vec<InventorySpec>,
    #[serde(default)]
    tickers: Vec<[i32; 3]>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(untagged)]
enum BoolLike {
    Bool(bool),
    Int(u8),
}

impl BoolLike {
    fn as_bool(self) -> bool {
        match self {
            Self::Bool(b) => b,
            Self::Int(v) => v != 0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CheckSpec {
    NoRefusal,
    MustSettle,
    ItemConservation,
    NoEscapedItems,
    NoLingeringItems {
        #[serde(default)]
        max_allowed: usize,
    },
    ReturnToBaseline,
    BlockStateContains {
        pos: [i32; 3],
        substring: String,
    },
    OutputPowered {
        pos: [i32; 3],
        expected: bool,
    },
}

#[derive(Debug, Clone, Deserialize)]
struct EvalBatchRequest {
    circuit: CircuitSpec,
    #[serde(default)]
    inputs: Option<Vec<[i32; 3]>>,
    #[serde(default)]
    outputs: Option<Vec<[i32; 3]>>,
    #[serde(default)]
    input_vectors: Vec<Vec<BoolLike>>,
    #[serde(default)]
    population: Vec<Vec<u8>>,
    #[serde(default)]
    include_comparators: bool,
    #[serde(default)]
    timed_inputs: Vec<SimdTimedInput>,
    #[serde(default)]
    expected_outputs: Vec<SimdOutputExpectation>,
    #[serde(default = "default_eval_ticks")]
    ticks: u64,
    #[serde(default = "default_true")]
    require_settle: bool,
    #[serde(default = "default_auto")]
    prefer_backend: String,
}

fn default_eval_ticks() -> u64 {
    40
}

fn default_true() -> bool {
    true
}

fn default_auto() -> String {
    "auto".to_string()
}

#[derive(Debug, Clone, Serialize)]
struct EvalBatchResponse {
    backend: String,
    gpu_adapter: Option<String>,
    batch_size: usize,
    num_inputs: usize,
    num_outputs: usize,
    outputs: Vec<Vec<bool>>,
    settle_ticks: Vec<u64>,
    passed: Vec<bool>,
    passed_count: usize,
    total_ticks_simulated: u64,
    elapsed_ms: f64,
    evals_per_sec: f64,
}

#[derive(Debug, Clone, Deserialize)]
struct EvolveStructuralRequest {
    circuit: CircuitSpec,
    scenarios: Vec<Scenario>,
    #[serde(default)]
    checks: Vec<CheckSpec>,
    #[serde(default)]
    config: StructuralConfig,
}

#[derive(Debug, Clone, Deserialize)]
struct FuzzSeedsRequest {
    circuit: CircuitSpec,
    scenario: Scenario,
    #[serde(default)]
    start_seed: i64,
    #[serde(default = "default_fuzz_count")]
    count: usize,
    #[serde(default)]
    seeds: Option<Vec<i64>>,
    #[serde(default)]
    checks: Vec<CheckSpec>,
    #[serde(default)]
    config: MassFuzzConfig,
}

fn default_fuzz_count() -> usize {
    256
}

#[derive(Debug, Clone, Serialize)]
struct InfoResponse {
    version: &'static str,
    cpu_threads: usize,
    jit_compiled: bool,
    gpu_compiled: bool,
    gpu_available: bool,
    gpu_adapter: Option<String>,
    gpu_backend: Option<String>,
}

fn build_simulation(spec: &CircuitSpec, origin_override: Option<[i32; 3]>) -> Result<(Simulation, Bounds), String> {
    if spec.blocks.is_empty() {
        return Err("circuit.blocks must not be empty".to_string());
    }
    let origin = origin_override.unwrap_or(spec.origin);

    let (bounds, world_bounds) = if let Some(ref b) = spec.bounds {
        let user_b = Bounds::new(
            Pos::new(b.min[0], b.min[1], b.min[2]),
            Pos::new(b.max[0], b.max[1], b.max[2]),
        );
        let pad_b = Bounds::new(
            Pos::new(b.min[0] - 2, b.min[1] - 2, b.min[2] - 2),
            Pos::new(b.max[0] + 2, b.max[1] + 2, b.max[2] + 2),
        );
        (user_b, pad_b)
    } else {
        let mut min = [i32::MAX; 3];
        let mut max = [i32::MIN; 3];
        for blk in &spec.blocks {
            for axis in 0..3 {
                min[axis] = min[axis].min(blk.pos[axis]);
                max[axis] = max[axis].max(blk.pos[axis]);
            }
        }
        let user_b = Bounds::new(
            Pos::new(min[0], min[1], min[2]),
            Pos::new(max[0], max[1], max[2]),
        );
        let pad_b = Bounds::new(
            Pos::new(min[0] - 2, min[1] - 2, min[2] - 2),
            Pos::new(max[0] + 2, max[1] + 2, max[2] + 2),
        );
        (user_b, pad_b)
    };

    let mut sim = Simulation::new(world_bounds);
    let mut resolved_blocks: Vec<(Pos, StateId, bool, bool)> = Vec::with_capacity(spec.blocks.len());
    for blk in &spec.blocks {
        let pos = Pos::new(blk.pos[0], blk.pos[1], blk.pos[2]);
        let sid = if blk.state == "minecraft:air" {
            StateId::AIR
        } else {
            sim.registry_mut()
                .intern(&blk.state)
                .map_err(|e| format!("failed to intern `{}`: {e:?}", blk.state))?
        };
        let is_be = blk.state.starts_with("minecraft:dropper")
            || blk.state.starts_with("minecraft:dispenser")
            || blk.state.starts_with("minecraft:hopper")
            || blk.state.starts_with("minecraft:chest")
            || blk.state.starts_with("minecraft:barrel")
            || blk.state.starts_with("minecraft:crafter")
            || blk.state.starts_with("minecraft:comparator");
        let is_hopper = blk.state.starts_with("minecraft:hopper");
        resolved_blocks.push((pos, sid, is_be, is_hopper));
    }

    intern_companions(sim.registry_mut());
    {
        let mut table = std::mem::take(sim.behaviours_mut());
        register_all_at(
            sim.registry_mut(),
            &mut table,
            Pos::new(origin[0], origin[1], origin[2]),
        );
        *sim.behaviours_mut() = table;
    }
    let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
    sim.set_physics_tables(solidity, frictions, heights, webs);

    for (pos, sid, is_be, is_hopper) in resolved_blocks {
        if sid != StateId::AIR {
            sim.world_mut().set(pos, sid);
        }
        if is_be {
            sim.mark_block_entity(pos);
        }
        if is_hopper {
            sim.add_block_entity_ticker(pos);
        }
    }

    for inv in &spec.inventories {
        let pos = Pos::new(inv.pos[0], inv.pos[1], inv.pos[2]);
        sim.mark_block_entity(pos);
        if inv.ticker {
            sim.add_block_entity_ticker(pos);
        }
        let stacks = inv
            .stacks
            .iter()
            .map(|s| ItemStack {
                slot: s.slot,
                id: s.id.clone(),
                count: s.count.clamp(1, 64),
                contents: None,
            })
            .collect();
        sim.set_inventory(
            pos,
            Inventory {
                slots: inv.slots,
                stacks,
                blocked_slots: inv.blocked_slots,
            },
        );
    }

    for &tpos in &spec.tickers {
        let pos = Pos::new(tpos[0], tpos[1], tpos[2]);
        sim.mark_block_entity(pos);
        sim.add_block_entity_ticker(pos);
    }

    sim.discard_recording();
    Ok((sim, bounds))
}

fn is_output_powered(sim: &Simulation, pos: Pos) -> bool {
    let sid = sim.world().get(pos);
    let Some(desc) = sim.registry().descriptor(sid) else {
        return false;
    };
    if desc.contains("lit=true") || desc.contains("powered=true") || desc.starts_with("minecraft:redstone_block") {
        return true;
    }
    if let Some(rest) = desc.split("power=").nth(1) {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(p) = digits.parse::<u8>() {
            return p > 0;
        }
    }
    false
}

fn build_check_set(specs: &[CheckSpec]) -> CheckSet {
    let mut set = CheckSet::new();
    if specs.is_empty() {
        return set.with(NoRefusal).with(MustSettle);
    }
    for spec in specs {
        match spec {
            CheckSpec::NoRefusal => set.push(NoRefusal),
            CheckSpec::MustSettle => set.push(MustSettle),
            CheckSpec::ItemConservation => set.push(ItemConservation),
            CheckSpec::NoEscapedItems => set.push(NoEscapedItems::default()),
            CheckSpec::NoLingeringItems { max_allowed } => {
                set.push(NoLingeringItems {
                    max_allowed: *max_allowed,
                });
            }
            CheckSpec::ReturnToBaseline => set.push(ReturnToBaseline),
            CheckSpec::BlockStateContains { pos, substring } => {
                let p = Pos::new(pos[0], pos[1], pos[2]);
                let needle = substring.clone();
                set.push(FnCheck::new(
                    format!("block_state_contains({},{},{})", p.x, p.y, p.z),
                    move |sim, _base, _sum| {
                        let sid = sim.world().get(p);
                        let desc = sim.registry().descriptor(sid).unwrap_or("minecraft:air");
                        if desc.contains(&needle) {
                            Ok(())
                        } else {
                            Err(format!(
                                "block at ({},{},{}) was `{desc}`, expected substring `{needle}`",
                                p.x, p.y, p.z
                            ))
                        }
                    },
                ));
            }
            CheckSpec::OutputPowered { pos, expected } => {
                let p = Pos::new(pos[0], pos[1], pos[2]);
                let want = *expected;
                set.push(FnCheck::new(
                    format!("output_powered({},{},{})", p.x, p.y, p.z),
                    move |sim, _base, _sum| {
                        let actual = is_output_powered(sim, p);
                        if actual == want {
                            Ok(())
                        } else {
                            Err(format!(
                                "output at ({},{},{}) powered={actual}, expected {want}",
                                p.x, p.y, p.z
                            ))
                        }
                    },
                ));
            }
        }
    }
    set
}

fn discover_io(
    sim: &Simulation,
    inputs: &Option<Vec<[i32; 3]>>,
    outputs: &Option<Vec<[i32; 3]>>,
) -> (Vec<Pos>, Vec<Pos>) {
    let in_pos = if let Some(ref ins) = inputs {
        ins.iter().map(|p| Pos::new(p[0], p[1], p[2])).collect()
    } else {
        let mut levers: Vec<Pos> = sim
            .world()
            .iter_non_air()
            .filter_map(|(pos, sid)| {
                let d = sim.registry().descriptor(sid)?;
                if d.starts_with("minecraft:lever") {
                    Some(pos)
                } else {
                    None
                }
            })
            .collect();
        levers.sort_by_key(|p| (p.x, p.y, p.z));
        levers
    };

    let out_pos = if let Some(ref outs) = outputs {
        outs.iter().map(|p| Pos::new(p[0], p[1], p[2])).collect()
    } else {
        let mut lamps: Vec<Pos> = sim
            .world()
            .iter_non_air()
            .filter_map(|(pos, sid)| {
                let d = sim.registry().descriptor(sid)?;
                if d.starts_with("minecraft:redstone_lamp") {
                    Some(pos)
                } else {
                    None
                }
            })
            .collect();
        lamps.sort_by_key(|p| (p.x, p.y, p.z));
        lamps
    };

    (in_pos, out_pos)
}

fn handle_info() -> InfoResponse {
    let cpu_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);

    #[cfg(feature = "gpu")]
    {
        match mc_lab::gpu_batch::GpuContext::shared() {
            Ok(ctx) => InfoResponse {
                version: env!("CARGO_PKG_VERSION"),
                cpu_threads,
                jit_compiled: cfg!(feature = "jit"),
                gpu_compiled: true,
                gpu_available: true,
                gpu_adapter: Some(ctx.adapter_name().to_string()),
                gpu_backend: Some(ctx.backend_name().to_string()),
            },
            Err(_) => InfoResponse {
                version: env!("CARGO_PKG_VERSION"),
                cpu_threads,
                jit_compiled: cfg!(feature = "jit"),
                gpu_compiled: true,
                gpu_available: false,
                gpu_adapter: None,
                gpu_backend: None,
            },
        }
    }

    #[cfg(not(feature = "gpu"))]
    {
        InfoResponse {
            version: env!("CARGO_PKG_VERSION"),
            cpu_threads,
            jit_compiled: cfg!(feature = "jit"),
            gpu_compiled: false,
            gpu_available: false,
            gpu_adapter: None,
            gpu_backend: None,
        }
    }
}

fn check_expected_outputs(
    outputs: &[bool],
    settled: bool,
    require_settle: bool,
    expected: &[SimdOutputExpectation],
) -> bool {
    if require_settle && !settled {
        return false;
    }
    for exp in expected {
        let actual = outputs.get(exp.output_index).copied().unwrap_or(false);
        if actual != exp.expected_on {
            return false;
        }
    }
    true
}

fn handle_eval_batch(req: EvalBatchRequest) -> Result<EvalBatchResponse, String> {
    let t0 = Instant::now();
    let (sim, _bounds) = build_simulation(&req.circuit, None)?;
    let (in_pos, out_pos) = discover_io(&sim, &req.inputs, &req.outputs);
    let num_inputs = in_pos.len();
    let num_outputs = out_pos.len();

    let is_pop_mode = !req.population.is_empty();
    let batch_size = if is_pop_mode {
        req.population.len()
    } else {
        req.input_vectors.len()
    };

    if batch_size == 0 {
        return Ok(EvalBatchResponse {
            backend: "empty".to_string(),
            gpu_adapter: None,
            batch_size: 0,
            num_inputs,
            num_outputs,
            outputs: Vec::new(),
            settle_ticks: Vec::new(),
            passed: Vec::new(),
            passed_count: 0,
            total_ticks_simulated: 0,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            evals_per_sec: 0.0,
        });
    }

    let prefer = req.prefer_backend.as_str();
    let compiled = if prefer == "mc_tick" {
        Err("mc_tick explicitly requested".to_string())
    } else {
        SimdCircuit::compile(&sim, &in_pos, &out_pos).map_err(|e| e.to_string())
    };

    if let Ok(circuit) = compiled {
        // 1. Try GPU backend when compiled with `--features gpu`.
        #[cfg(feature = "gpu")]
        if prefer == "auto" || prefer == "gpu" {
            if let Ok(gpu) = mc_lab::gpu_batch::GpuSimdEvaluator::compile(&circuit) {
                if let Ok(resp) = eval_batch_gpu(&gpu, &sim, &circuit, &req, t0) {
                    return Ok(resp);
                }
            }
        }

        // 2. Use native Cranelift 256-lane SIMD JIT when compiled with `--features jit`!
        #[cfg(feature = "jit")]
        if prefer == "auto" || prefer == "jit" || prefer == "cpu_jit_simd256" {
            if let Ok(jit) = circuit.compile_jit() {
                if let Ok(resp) = eval_batch_jit_simd256(&sim, &jit, &req, t0) {
                    return Ok(resp);
                }
            }
        }

        // 3. Fall back to 256-lane CPU SIMD interpreter backend!
        if prefer != "mc_tick" {
            return eval_batch_simd256(&sim, &circuit, &req, t0);
        }
    }

    // 3. Automatic fallback to checkpoint-pooled parallel `mc-tick`!
    eval_batch_mc_tick(&req, &in_pos, &out_pos, t0)
}

#[cfg(feature = "gpu")]
fn eval_batch_gpu(
    gpu: &mc_lab::gpu_batch::GpuSimdEvaluator,
    sim: &Simulation,
    circuit: &SimdCircuit,
    req: &EvalBatchRequest,
    t0: Instant,
) -> Result<EvalBatchResponse, String> {
    use mc_lab::gpu_batch::{GpuTimedInput, GpuVariantWord};

    let num_inputs = circuit.num_inputs();
    let num_outputs = circuit.num_outputs();
    let adapter = Some(gpu.adapter_name().to_string());

    if req.population.is_empty() {
        // Input-vector evaluation mode.
        let batch_size = req.input_vectors.len();
        if circuit.is_combinational() && req.timed_inputs.is_empty() {
            let num_words = batch_size.div_ceil(32);
            let mut in_words = vec![0u32; num_inputs * num_words];
            for (idx, vec_in) in req.input_vectors.iter().enumerate() {
                let w = idx / 32;
                let lane = idx % 32;
                for (in_i, val) in vec_in.iter().enumerate().take(num_inputs) {
                    if val.as_bool() {
                        in_words[in_i * num_words + w] |= 1u32 << lane;
                    }
                }
            }
            let out_words = gpu.eval_combinational_gpu(&in_words, num_words)?;
            let mut outputs = Vec::with_capacity(batch_size);
            let mut passed = Vec::with_capacity(batch_size);
            let mut passed_count = 0usize;
            for idx in 0..batch_size {
                let w = idx / 32;
                let lane = idx % 32;
                let row: Vec<bool> = (0..num_outputs)
                    .map(|o| ((out_words[o * num_words + w] >> lane) & 1) != 0)
                    .collect();
                let ok = check_expected_outputs(&row, true, req.require_settle, &req.expected_outputs);
                if ok {
                    passed_count += 1;
                }
                outputs.push(row);
                passed.push(ok);
            }
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let secs = (elapsed_ms / 1000.0).max(1e-9);
            return Ok(EvalBatchResponse {
                backend: "gpu_combinational".to_string(),
                gpu_adapter: adapter,
                batch_size,
                num_inputs,
                num_outputs,
                outputs,
                settle_ticks: vec![0; batch_size],
                passed,
                passed_count,
                total_ticks_simulated: 0,
                elapsed_ms,
                evals_per_sec: batch_size as f64 / secs,
            });
        }

        // Sequential GPU evaluation for input vectors in 32-lane chunks.
        let default_variant = vec![GpuVariantWord::default_for(gpu)];
        let sample_outputs: Vec<usize> = (0..num_outputs).collect();
        let mut outputs = Vec::with_capacity(batch_size);
        let mut passed = Vec::with_capacity(batch_size);
        let mut passed_count = 0usize;
        let ticks = req.ticks as usize;

        for chunk in req.input_vectors.chunks(32) {
            let mut timed: Vec<GpuTimedInput> = Vec::with_capacity(num_inputs + req.timed_inputs.len());
            for in_i in 0..num_inputs {
                let mut mask = 0u32;
                for (lane, vec_in) in chunk.iter().enumerate() {
                    if vec_in.get(in_i).map(|v| v.as_bool()).unwrap_or(false) {
                        mask |= 1u32 << lane;
                    }
                }
                timed.push(GpuTimedInput {
                    tick: 0,
                    input_index: in_i as u32,
                    lane_mask: mask,
                });
            }
            for ev in &req.timed_inputs {
                timed.push(GpuTimedInput::broadcast(
                    ev.tick as u32,
                    ev.input_index as u32,
                    ev.powered,
                ));
            }
            let raw = gpu.eval_sequential_variants_gpu(&default_variant, &timed, ticks, &sample_outputs)?;
            for lane in 0..chunk.len() {
                let row: Vec<bool> = (0..num_outputs)
                    .map(|o| ((raw[o] >> lane) & 1) != 0)
                    .collect();
                let ok = check_expected_outputs(&row, true, false, &req.expected_outputs);
                if ok {
                    passed_count += 1;
                }
                outputs.push(row);
                passed.push(ok);
            }
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let secs = (elapsed_ms / 1000.0).max(1e-9);
        let total_ticks = (batch_size as u64) * req.ticks;
        return Ok(EvalBatchResponse {
            backend: "gpu_sequential".to_string(),
            gpu_adapter: adapter,
            batch_size,
            num_inputs,
            num_outputs,
            outputs,
            settle_ticks: vec![req.ticks; batch_size],
            passed,
            passed_count,
            total_ticks_simulated: total_ticks,
            elapsed_ms,
            evals_per_sec: batch_size as f64 / secs,
        });
    }

    // Population (delay / comparator-mode genomes) evaluation mode on GPU!
    let space = GeneSpace::discover(sim, req.include_comparators);
    let genomes: Vec<Genome> = req
        .population
        .iter()
        .map(|row| Genome {
            alleles: row.clone(),
        })
        .collect();
    let batch_size = genomes.len();

    let scenario = mc_lab::evolve::SimdEvalScenario {
        inputs: req.timed_inputs.clone(),
        settle_ticks: req.ticks,
        require_settle: req.require_settle,
        expected_outputs: req.expected_outputs.clone(),
    };
    let (total_ticks, ga_scores) = gpu.score_genomes_gpu(&space, &genomes, &[scenario])?;

    let variants = GpuVariantWord::pack_genomes(gpu, &space, &genomes);
    let gpu_inputs: Vec<GpuTimedInput> = req
        .timed_inputs
        .iter()
        .map(|ev| GpuTimedInput::broadcast(ev.tick as u32, ev.input_index as u32, ev.powered))
        .collect();
    let sample_outputs: Vec<usize> = (0..num_outputs).collect();
    let max_in_tick = req.timed_inputs.iter().map(|e| e.tick).max().unwrap_or(0);
    let total_steps = (max_in_tick + req.ticks) as usize;
    let raw_outs = gpu.eval_sequential_variants_gpu(
        &variants,
        &gpu_inputs,
        total_steps,
        &sample_outputs,
    )?;
    let num_words = variants.len();

    let mut outputs = Vec::with_capacity(batch_size);
    let mut settle_ticks = Vec::with_capacity(batch_size);
    let mut passed = Vec::with_capacity(batch_size);
    let mut passed_count = 0usize;

    for (idx, score) in ga_scores.iter().enumerate().take(batch_size) {
        let w = idx / 32;
        let lane = idx % 32;
        let row: Vec<bool> = (0..num_outputs)
            .map(|o| ((raw_outs[o * num_words + w] >> lane) & 1) != 0)
            .collect();
        let ok = score.passed_scenarios == 1;
        if ok {
            passed_count += 1;
        }
        outputs.push(row);
        settle_ticks.push(score.total_settle_ticks);
        passed.push(ok);
    }

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let secs = (elapsed_ms / 1000.0).max(1e-9);
    Ok(EvalBatchResponse {
        backend: "gpu_sequential".to_string(),
        gpu_adapter: adapter,
        batch_size,
        num_inputs,
        num_outputs,
        outputs,
        settle_ticks,
        passed,
        passed_count,
        total_ticks_simulated: total_ticks,
        elapsed_ms,
        evals_per_sec: batch_size as f64 / secs,
    })
}

#[cfg(feature = "jit")]
fn eval_batch_jit_simd256(
    sim: &Simulation,
    jit: &mc_lab::jit_simd::JitSimdCircuit,
    req: &EvalBatchRequest,
    t0: Instant,
) -> Result<EvalBatchResponse, String> {
    let num_inputs = jit.num_inputs();
    let num_outputs = jit.num_outputs();

    if req.population.is_empty() {
        let batch_size = req.input_vectors.len();
        if jit.is_combinational() && req.timed_inputs.is_empty() {
            let num_blocks = batch_size.div_ceil(256);
            let mut flat_in = vec![[0u64; 4]; num_blocks * num_inputs];
            for (b_idx, chunk) in req.input_vectors.chunks(256).enumerate() {
                let base = b_idx * num_inputs;
                for (lane, vec_in) in chunk.iter().enumerate() {
                    let bank = lane / 64;
                    let bit = lane % 64;
                    for (in_i, val) in vec_in.iter().enumerate().take(num_inputs) {
                        if val.as_bool() {
                            flat_in[base + in_i][bank] |= 1u64 << bit;
                        }
                    }
                }
            }
            let mut flat_out = vec![[0u64; 4]; num_blocks * num_outputs];
            jit.eval_combinational_256_flat(&flat_in, &mut flat_out, num_blocks)
                .map_err(|e| e.to_string())?;

            let mut outputs = Vec::with_capacity(batch_size);
            let mut passed = Vec::with_capacity(batch_size);
            let mut passed_count = 0usize;
            for idx in 0..batch_size {
                let b_idx = idx / 256;
                let lane = idx % 256;
                let bank = lane / 64;
                let bit = lane % 64;
                let base = b_idx * num_outputs;
                let row: Vec<bool> = (0..num_outputs)
                    .map(|o| ((flat_out[base + o][bank] >> bit) & 1) != 0)
                    .collect();
                let ok = check_expected_outputs(&row, true, req.require_settle, &req.expected_outputs);
                if ok {
                    passed_count += 1;
                }
                outputs.push(row);
                passed.push(ok);
            }
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let secs = (elapsed_ms / 1000.0).max(1e-9);
            return Ok(EvalBatchResponse {
                backend: "cpu_jit_simd256_combinational".to_string(),
                gpu_adapter: None,
                batch_size,
                num_inputs,
                num_outputs,
                outputs,
                settle_ticks: vec![0; batch_size],
                passed,
                passed_count,
                total_ticks_simulated: 0,
                elapsed_ms,
                evals_per_sec: batch_size as f64 / secs,
            });
        }

        // Sequential 256-lane native JIT for input vectors.
        let mut sorted_inputs = req.timed_inputs.clone();
        sorted_inputs.sort_by_key(|e| e.tick);
        let mut state = jit.new_seq_state_256();
        let mut outputs = Vec::with_capacity(batch_size);
        let mut settle_ticks = Vec::with_capacity(batch_size);
        let mut passed = Vec::with_capacity(batch_size);
        let mut passed_count = 0usize;
        let mut total_ticks = 0u64;

        for chunk in req.input_vectors.chunks(256) {
            state.reset(jit);
            for in_i in 0..num_inputs {
                let mut masks = [0u64; 4];
                for (lane, vec_in) in chunk.iter().enumerate() {
                    if vec_in.get(in_i).map(|v| v.as_bool()).unwrap_or(false) {
                        masks[lane / 64] |= 1u64 << (lane % 64);
                    }
                }
                state.set_input_256(jit, in_i, masks);
            }
            let (chunk_t, chunk_out, chunk_settle, chunk_pass) = run_jit_simd256_chunk(
                jit,
                &mut state,
                chunk.len(),
                &sorted_inputs,
                req.ticks,
                req.require_settle,
                &req.expected_outputs,
            );
            total_ticks += chunk_t;
            passed_count += chunk_pass.iter().filter(|&&p| p).count();
            outputs.extend(chunk_out);
            settle_ticks.extend(chunk_settle);
            passed.extend(chunk_pass);
        }

        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let secs = (elapsed_ms / 1000.0).max(1e-9);
        return Ok(EvalBatchResponse {
            backend: "cpu_jit_simd256_sequential".to_string(),
            gpu_adapter: None,
            batch_size,
            num_inputs,
            num_outputs,
            outputs,
            settle_ticks,
            passed,
            passed_count,
            total_ticks_simulated: total_ticks,
            elapsed_ms,
            evals_per_sec: batch_size as f64 / secs,
        });
    }

    // Population mode on 256-lane native JIT.
    let space = GeneSpace::discover(sim, req.include_comparators);
    let genomes: Vec<Genome> = req
        .population
        .iter()
        .map(|row| Genome {
            alleles: row.clone(),
        })
        .collect();
    let batch_size = genomes.len();
    let mut sorted_inputs = req.timed_inputs.clone();
    sorted_inputs.sort_by_key(|e| e.tick);

    let mut state = jit.new_seq_state_256();
    let mut outputs = Vec::with_capacity(batch_size);
    let mut settle_ticks = Vec::with_capacity(batch_size);
    let mut passed = Vec::with_capacity(batch_size);
    let mut passed_count = 0usize;
    let mut total_ticks = 0u64;

    for chunk in genomes.chunks(256) {
        state.reset(jit);
        state.load_genomes(jit, &space, chunk);
        let (chunk_t, chunk_out, chunk_settle, chunk_pass) = run_jit_simd256_chunk(
            jit,
            &mut state,
            chunk.len(),
            &sorted_inputs,
            req.ticks,
            req.require_settle,
            &req.expected_outputs,
        );
        total_ticks += chunk_t;
        passed_count += chunk_pass.iter().filter(|&&p| p).count();
        outputs.extend(chunk_out);
        settle_ticks.extend(chunk_settle);
        passed.extend(chunk_pass);
    }

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let secs = (elapsed_ms / 1000.0).max(1e-9);
    Ok(EvalBatchResponse {
        backend: "cpu_jit_simd256_sequential".to_string(),
        gpu_adapter: None,
        batch_size,
        num_inputs,
        num_outputs,
        outputs,
        settle_ticks,
        passed,
        passed_count,
        total_ticks_simulated: total_ticks,
        elapsed_ms,
        evals_per_sec: batch_size as f64 / secs,
    })
}

#[cfg(feature = "jit")]
#[allow(clippy::type_complexity)]
fn run_jit_simd256_chunk(
    jit: &mc_lab::jit_simd::JitSimdCircuit,
    state: &mut mc_lab::jit_simd::JitSeqState256,
    active: usize,
    sorted_inputs: &[SimdTimedInput],
    settle_budget: u64,
    require_settle: bool,
    expected: &[SimdOutputExpectation],
) -> (u64, Vec<Vec<bool>>, Vec<u64>, Vec<bool>) {
    let mut elapsed = 0u64;
    let mut last_active = [0u64; 256];

    for ev in sorted_inputs {
        if ev.tick > elapsed {
            let gap = ev.tick - elapsed;
            state.run_exact_into(jit, gap, elapsed, &mut last_active);
            elapsed = ev.tick;
        }
        let m = if ev.powered { !0u64 } else { 0u64 };
        state.set_input_256(jit, ev.input_index, [m; 4]);
    }

    let settle_start = elapsed;
    let settle_run = state.run_until_quiescent_into(jit, settle_budget, settle_start, &mut last_active);

    let num_outputs = jit.num_outputs();
    let out_masks: Vec<[u64; 4]> = (0..num_outputs).map(|o| state.output_256(jit, o)).collect();
    let pending = state.pending_lanes();

    let mut outputs = Vec::with_capacity(active);
    let mut settle_ticks = Vec::with_capacity(active);
    let mut passed = Vec::with_capacity(active);

    for (lane, &last_t) in last_active.iter().enumerate().take(active) {
        let bank = lane / 64;
        let bit = lane % 64;
        let is_pending = ((pending[bank] >> bit) & 1) != 0;
        let row: Vec<bool> = out_masks
            .iter()
            .map(|m| ((m[bank] >> bit) & 1) != 0)
            .collect();
        let ok = check_expected_outputs(&row, !is_pending, require_settle, expected);
        let lane_t = if is_pending {
            settle_start + settle_budget
        } else if last_t > 0 {
            last_t
        } else {
            settle_start + settle_run
        };
        outputs.push(row);
        settle_ticks.push(lane_t);
        passed.push(ok);
    }

    let total_ticks = (active as u64) * (settle_start + settle_run);
    (total_ticks, outputs, settle_ticks, passed)
}

fn eval_batch_simd256(
    sim: &Simulation,
    circuit: &SimdCircuit,
    req: &EvalBatchRequest,
    t0: Instant,
) -> Result<EvalBatchResponse, String> {
    let num_inputs = circuit.num_inputs();
    let num_outputs = circuit.num_outputs();

    if req.population.is_empty() {
        let batch_size = req.input_vectors.len();
        if circuit.is_combinational() && req.timed_inputs.is_empty() && circuit.is_pure_digital() {
            let mut outputs = Vec::with_capacity(batch_size);
            let mut passed = Vec::with_capacity(batch_size);
            let mut passed_count = 0usize;

            for chunk in req.input_vectors.chunks(256) {
                let mut in_masks = vec![[0u64; 4]; num_inputs];
                for (lane, vec_in) in chunk.iter().enumerate() {
                    let bank = lane / 64;
                    let bit = lane % 64;
                    for (in_i, val) in vec_in.iter().enumerate().take(num_inputs) {
                        if val.as_bool() {
                            in_masks[in_i][bank] |= 1u64 << bit;
                        }
                    }
                }
                let mut out_masks = vec![[0u64; 4]; num_outputs];
                circuit
                    .eval_combinational_256(&in_masks, &mut out_masks)
                    .map_err(|e| e.to_string())?;
                for lane in 0..chunk.len() {
                    let bank = lane / 64;
                    let bit = lane % 64;
                    let row: Vec<bool> = (0..num_outputs)
                        .map(|o| ((out_masks[o][bank] >> bit) & 1) != 0)
                        .collect();
                    let ok = check_expected_outputs(
                        &row,
                        true,
                        req.require_settle,
                        &req.expected_outputs,
                    );
                    if ok {
                        passed_count += 1;
                    }
                    outputs.push(row);
                    passed.push(ok);
                }
            }
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let secs = (elapsed_ms / 1000.0).max(1e-9);
            return Ok(EvalBatchResponse {
                backend: "cpu_simd256_combinational".to_string(),
                gpu_adapter: None,
                batch_size,
                num_inputs,
                num_outputs,
                outputs,
                settle_ticks: vec![0; batch_size],
                passed,
                passed_count,
                total_ticks_simulated: 0,
                elapsed_ms,
                evals_per_sec: batch_size as f64 / secs,
            });
        }

        // Sequential 256-lane SIMD for input vectors.
        let mut sorted_inputs = req.timed_inputs.clone();
        sorted_inputs.sort_by_key(|e| e.tick);
        let mut batch = SimdSeqBatch256::new(circuit);
        let mut outputs = Vec::with_capacity(batch_size);
        let mut settle_ticks = Vec::with_capacity(batch_size);
        let mut passed = Vec::with_capacity(batch_size);
        let mut passed_count = 0usize;
        let mut total_ticks = 0u64;

        for chunk in req.input_vectors.chunks(256) {
            batch.reset(circuit);
            for in_i in 0..num_inputs {
                let mut masks = [0u64; 4];
                for (lane, vec_in) in chunk.iter().enumerate() {
                    if vec_in.get(in_i).map(|v| v.as_bool()).unwrap_or(false) {
                        masks[lane / 64] |= 1u64 << (lane % 64);
                    }
                }
                batch.set_input_256(circuit, in_i, masks);
            }
            let (chunk_t, chunk_out, chunk_settle, chunk_pass) = run_simd256_chunk(
                circuit,
                &mut batch,
                chunk.len(),
                &sorted_inputs,
                req.ticks,
                req.require_settle,
                &req.expected_outputs,
            );
            total_ticks += chunk_t;
            passed_count += chunk_pass.iter().filter(|&&p| p).count();
            outputs.extend(chunk_out);
            settle_ticks.extend(chunk_settle);
            passed.extend(chunk_pass);
        }

        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let secs = (elapsed_ms / 1000.0).max(1e-9);
        return Ok(EvalBatchResponse {
            backend: "cpu_simd256_sequential".to_string(),
            gpu_adapter: None,
            batch_size,
            num_inputs,
            num_outputs,
            outputs,
            settle_ticks,
            passed,
            passed_count,
            total_ticks_simulated: total_ticks,
            elapsed_ms,
            evals_per_sec: batch_size as f64 / secs,
        });
    }

    // Population mode on 256-lane CPU SIMD.
    let space = GeneSpace::discover(sim, req.include_comparators);
    let genomes: Vec<Genome> = req
        .population
        .iter()
        .map(|row| Genome {
            alleles: row.clone(),
        })
        .collect();
    let batch_size = genomes.len();
    let mut sorted_inputs = req.timed_inputs.clone();
    sorted_inputs.sort_by_key(|e| e.tick);

    let mut batch = SimdSeqBatch256::new(circuit);
    let mut outputs = Vec::with_capacity(batch_size);
    let mut settle_ticks = Vec::with_capacity(batch_size);
    let mut passed = Vec::with_capacity(batch_size);
    let mut passed_count = 0usize;
    let mut total_ticks = 0u64;

    for chunk in genomes.chunks(256) {
        batch.reset(circuit);
        batch.load_genomes_256(circuit, &space, chunk);
        let (chunk_t, chunk_out, chunk_settle, chunk_pass) = run_simd256_chunk(
            circuit,
            &mut batch,
            chunk.len(),
            &sorted_inputs,
            req.ticks,
            req.require_settle,
            &req.expected_outputs,
        );
        total_ticks += chunk_t;
        passed_count += chunk_pass.iter().filter(|&&p| p).count();
        outputs.extend(chunk_out);
        settle_ticks.extend(chunk_settle);
        passed.extend(chunk_pass);
    }

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let secs = (elapsed_ms / 1000.0).max(1e-9);
    Ok(EvalBatchResponse {
        backend: "cpu_simd256_sequential".to_string(),
        gpu_adapter: None,
        batch_size,
        num_inputs,
        num_outputs,
        outputs,
        settle_ticks,
        passed,
        passed_count,
        total_ticks_simulated: total_ticks,
        elapsed_ms,
        evals_per_sec: batch_size as f64 / secs,
    })
}

#[allow(clippy::type_complexity)]
fn run_simd256_chunk(
    circuit: &SimdCircuit,
    batch: &mut SimdSeqBatch256,
    active: usize,
    sorted_inputs: &[SimdTimedInput],
    settle_budget: u64,
    require_settle: bool,
    expected: &[SimdOutputExpectation],
) -> (u64, Vec<Vec<bool>>, Vec<u64>, Vec<bool>) {
    let mut elapsed = 0u64;
    let mut last_active = [0u64; 256];

    let record_act = |act: [u64; 4], tick: u64, last_active: &mut [u64; 256]| {
        for (bank, &bits_init) in act.iter().enumerate() {
            let mut bits = bits_init;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                last_active[bank * 64 + bit] = tick;
                bits &= bits - 1;
            }
        }
    };

    for ev in sorted_inputs {
        if ev.tick > elapsed {
            for _ in 0..(ev.tick - elapsed) {
                let act = batch.step(circuit);
                elapsed += 1;
                record_act(act, elapsed, &mut last_active);
            }
        }
        let m = if ev.powered { !0u64 } else { 0u64 };
        batch.set_input_256(circuit, ev.input_index, [m; 4]);
    }

    let settle_start = elapsed;
    let mut settle_run = 0u64;
    for _ in 0..settle_budget {
        let all_q = (0..4).all(|b| batch.bank(b).is_all_quiescent());
        if all_q {
            break;
        }
        let act = batch.step(circuit);
        elapsed += 1;
        settle_run += 1;
        record_act(act, elapsed, &mut last_active);
    }

    let num_outputs = circuit.num_outputs();
    let out_masks: Vec<[u64; 4]> = (0..num_outputs)
        .map(|o| batch.output_256(circuit, o))
        .collect();
    let pending: [u64; 4] = [
        batch.bank(0).pending_lanes(),
        batch.bank(1).pending_lanes(),
        batch.bank(2).pending_lanes(),
        batch.bank(3).pending_lanes(),
    ];

    let mut outputs = Vec::with_capacity(active);
    let mut settle_ticks = Vec::with_capacity(active);
    let mut passed = Vec::with_capacity(active);

    for (lane, &last_t) in last_active.iter().enumerate().take(active) {
        let bank = lane / 64;
        let bit = lane % 64;
        let is_pending = ((pending[bank] >> bit) & 1) != 0;
        let row: Vec<bool> = out_masks
            .iter()
            .map(|m| ((m[bank] >> bit) & 1) != 0)
            .collect();
        let ok = check_expected_outputs(&row, !is_pending, require_settle, expected);
        let lane_t = if is_pending {
            settle_start + settle_budget
        } else if last_t > 0 {
            last_t
        } else {
            settle_start + settle_run
        };
        outputs.push(row);
        settle_ticks.push(lane_t);
        passed.push(ok);
    }

    let total_ticks = (active as u64) * (settle_start + settle_run);
    (total_ticks, outputs, settle_ticks, passed)
}

fn eval_batch_mc_tick(
    req: &EvalBatchRequest,
    in_pos: &[Pos],
    out_pos: &[Pos],
    t0: Instant,
) -> Result<EvalBatchResponse, String> {
    let (probe_sim, _) = build_simulation(&req.circuit, None)?;
    let space = GeneSpace::discover(&probe_sim, req.include_comparators);
    let pool = PooledPopulationEvaluator::default();
    let is_pop = !req.population.is_empty();
    let mut sorted_inputs = req.timed_inputs.clone();
    sorted_inputs.sort_by_key(|e| e.tick);

    enum Variant {
        Inputs(Vec<bool>),
        Genome(Genome),
    }

    let variants: Vec<Variant> = if is_pop {
        req.population
            .iter()
            .map(|row| {
                Variant::Genome(Genome {
                    alleles: row.clone(),
                })
            })
            .collect()
    } else {
        req.input_vectors
            .iter()
            .map(|row| Variant::Inputs(row.iter().map(|b| b.as_bool()).collect()))
            .collect()
    };
    let batch_size = variants.len();

    let outcomes = pool.run_session(
        || {
            let (mut sim, _) = build_simulation(&req.circuit, None).expect("validated circuit");
            let resolved = space.prepare_simulation(&mut sim, req.circuit.origin);
            let cp = sim.checkpoint();
            (sim, cp, resolved)
        },
        |(sim, cp, resolved), item: &Variant| {
            sim.restore(cp);
            match item {
                Variant::Inputs(bits) => {
                    for (idx, &on) in bits.iter().enumerate() {
                        if let Some(&pos) = in_pos.get(idx) {
                            let cur = is_output_powered(sim, pos);
                            if cur != on {
                                sim.use_block(pos);
                            }
                        }
                    }
                }
                Variant::Genome(g) => {
                    space.apply_resolved(sim, resolved, g);
                }
            }

            let start_tick = sim.tick_count();
            let mut elapsed = 0u64;
            for ev in &sorted_inputs {
                if ev.tick > elapsed {
                    let _ = sim.run(ev.tick - elapsed);
                    elapsed = ev.tick;
                }
                if let Some(&pos) = in_pos.get(ev.input_index) {
                    let cur = is_output_powered(sim, pos);
                    if cur != ev.powered {
                        sim.use_block(pos);
                    }
                }
            }
            let stop = sim.run_until_quiescent(req.ticks);
            let ticks_run = sim.tick_count().saturating_sub(start_tick);
            let settled = sim.is_quiescent() || stop == mc_tick::StopReason::Quiescent;
            let row: Vec<bool> = out_pos
                .iter()
                .map(|&p| is_output_powered(sim, p))
                .collect();
            let ok = check_expected_outputs(&row, settled, req.require_settle, &req.expected_outputs);
            (row, ticks_run, ok)
        },
        |handle| handle.eval_batch(variants),
    );

    let mut outputs = Vec::with_capacity(batch_size);
    let mut settle_ticks = Vec::with_capacity(batch_size);
    let mut passed = Vec::with_capacity(batch_size);
    let mut passed_count = 0usize;
    let mut total_ticks = 0u64;
    for (row, t, ok) in outcomes {
        if ok {
            passed_count += 1;
        }
        total_ticks += t;
        outputs.push(row);
        settle_ticks.push(t);
        passed.push(ok);
    }

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let secs = (elapsed_ms / 1000.0).max(1e-9);
    Ok(EvalBatchResponse {
        backend: "mc_tick_pooled".to_string(),
        gpu_adapter: None,
        batch_size,
        num_inputs: in_pos.len(),
        num_outputs: out_pos.len(),
        outputs,
        settle_ticks,
        passed,
        passed_count,
        total_ticks_simulated: total_ticks,
        elapsed_ms,
        evals_per_sec: batch_size as f64 / secs,
    })
}

fn handle_evolve_structural(req: EvolveStructuralRequest) -> Result<Value, String> {
    // Validate circuit construction up front so invalid descriptors report a clean error.
    let _ = build_simulation(&req.circuit, None)?;
    let checks = build_check_set(&req.checks);
    let engine = StructuralEvolutionEngine::new(req.config);
    let circuit = req.circuit;
    let report = engine.evolve(&req.scenarios, &checks, |origin| {
        build_simulation(&circuit, Some(origin)).expect("validated circuit")
    });
    serde_json::to_value(report).map_err(|e| format!("serialize report: {e}"))
}

fn handle_fuzz_seeds(req: FuzzSeedsRequest) -> Result<Value, String> {
    let _ = build_simulation(&req.circuit, Some(req.scenario.origin))?;
    let checks = build_check_set(&req.checks);
    let fuzzer = MassFuzzer::with_config(req.config);
    let circuit = req.circuit;
    let report = if let Some(ref explicit_seeds) = req.seeds {
        fuzzer.fuzz_seeds(&req.scenario, explicit_seeds, &checks, |origin| {
            build_simulation(&circuit, Some(origin)).expect("validated circuit")
        })
    } else {
        fuzzer.fuzz_seed_range(&req.scenario, req.start_seed, req.count, &checks, |origin| {
            build_simulation(&circuit, Some(origin)).expect("validated circuit")
        })
    };
    serde_json::to_value(report).map_err(|e| format!("serialize report: {e}"))
}

fn dispatch_json_request(raw: Value) -> (Option<Value>, bool, Result<Value, String>) {
    let id = raw.get("id").cloned();
    let cmd = raw
        .get("cmd")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    if cmd == "shutdown" || cmd == "quit" {
        return (id, true, Ok(json!({"bye": true})));
    }

    let result = match cmd.as_str() {
        "info" => serde_json::to_value(handle_info()).map_err(|e| e.to_string()),
        "eval_batch" | "eval-batch" => serde_json::from_value::<EvalBatchRequest>(raw)
            .map_err(|e| format!("invalid eval_batch payload: {e}"))
            .and_then(handle_eval_batch)
            .and_then(|r| serde_json::to_value(r).map_err(|e| e.to_string())),
        "evolve_structural" | "evolve-structural" => {
            serde_json::from_value::<EvolveStructuralRequest>(raw)
                .map_err(|e| format!("invalid evolve_structural payload: {e}"))
                .and_then(handle_evolve_structural)
        }
        "fuzz_seeds" | "fuzz-seeds" => serde_json::from_value::<FuzzSeedsRequest>(raw)
            .map_err(|e| format!("invalid fuzz_seeds payload: {e}"))
            .and_then(handle_fuzz_seeds),
        other => Err(format!(
            "unknown command `{other}`; expected one of: info, eval_batch, evolve_structural, fuzz_seeds, shutdown"
        )),
    };

    (id, false, result)
}

fn write_envelope<W: Write>(
    out: &mut W,
    id: Option<Value>,
    result: Result<Value, String>,
) -> io::Result<()> {
    let envelope = match result {
        Ok(val) => match id {
            Some(req_id) => json!({"id": req_id, "ok": true, "result": val}),
            None => json!({"ok": true, "result": val}),
        },
        Err(err) => match id {
            Some(req_id) => json!({"id": req_id, "ok": false, "error": err}),
            None => json!({"ok": false, "error": err}),
        },
    };
    serde_json::to_writer(&mut *out, &envelope)
        .map_err(|e| io::Error::other(format!("json write error: {e}")))?;
    out.write_all(b"\n")?;
    out.flush()
}

fn run_serve_loop() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(trimmed) {
            Ok(val) => {
                let (id, should_exit, res) = dispatch_json_request(val);
                write_envelope(&mut out, id, res)?;
                if should_exit {
                    break;
                }
            }
            Err(e) => {
                write_envelope(&mut out, None, Err(format!("invalid JSON line: {e}")))?;
            }
        }
    }
    Ok(())
}

fn read_single_payload(args: &[String]) -> Result<Value, String> {
    if let Some(arg) = args.first() {
        if arg == "--input" {
            let path = args
                .get(1)
                .ok_or_else(|| "missing file path after --input".to_string())?;
            let text = std::fs::read_to_string(path)
                .map_err(|e| format!("failed to read `{path}`: {e}"))?;
            return serde_json::from_str(&text).map_err(|e| format!("invalid JSON in `{path}`: {e}"));
        }
        return serde_json::from_str(arg).map_err(|e| format!("invalid JSON argument: {e}"));
    }

    let mut buf = String::new();
    io::stdin()
        .read_line(&mut buf)
        .map_err(|e| format!("failed to read stdin: {e}"))?;
    if buf.trim().is_empty() {
        return Err("expected JSON payload on stdin".to_string());
    }
    // Read any remaining stdin lines if pretty-printed JSON was piped.
    let mut rest = String::new();
    let _ = io::Read::read_to_string(&mut io::stdin(), &mut rest);
    buf.push_str(&rest);
    serde_json::from_str(&buf).map_err(|e| format!("invalid JSON payload: {e}"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdout = io::BufWriter::new(io::stdout().lock());

    match args.first().map(String::as_str) {
        Some("--serve") | Some("serve") => {
            if let Err(e) = run_serve_loop() {
                eprintln!("mc-lab-cli serve error: {e}");
                std::process::exit(1);
            }
        }
        Some("info") => {
            let res = serde_json::to_value(handle_info()).map_err(|e| e.to_string());
            let _ = write_envelope(&mut stdout, None, res);
        }
        Some(cmd @ ("eval_batch" | "eval-batch" | "evolve_structural" | "evolve-structural" | "fuzz_seeds" | "fuzz-seeds")) => {
            let mut val = match read_single_payload(&args[1..]) {
                Ok(v) => v,
                Err(e) => {
                    let _ = write_envelope(&mut stdout, None, Err(e));
                    std::process::exit(1);
                }
            };
            if let Some(obj) = val.as_object_mut() {
                obj.entry("cmd").or_insert_with(|| Value::String(cmd.to_string()));
            }
            let (id, _, res) = dispatch_json_request(val);
            let ok = res.is_ok();
            let _ = write_envelope(&mut stdout, id, res);
            if !ok {
                std::process::exit(1);
            }
        }
        None => {
            // Read one JSON command object from stdin.
            let val = match read_single_payload(&[]) {
                Ok(v) => v,
                Err(e) => {
                    let _ = write_envelope(&mut stdout, None, Err(e));
                    std::process::exit(1);
                }
            };
            let (id, _, res) = dispatch_json_request(val);
            let ok = res.is_ok();
            let _ = write_envelope(&mut stdout, id, res);
            if !ok {
                std::process::exit(1);
            }
        }
        Some("--help") | Some("-h") => {
            println!("mc-lab-cli — JSONL worker & ML-GA bridge for mc-lab");
            println!("Usage:");
            println!("  mc-lab-cli --serve                     Persistent JSONL worker over stdin/stdout");
            println!("  mc-lab-cli info                        Print CPU/GPU capability JSON");
            println!("  mc-lab-cli eval_batch [JSON|--input F] Evaluate input vectors or genome batch");
            println!("  mc-lab-cli evolve_structural [JSON]    Run NSGA-II structural evolution");
            println!("  mc-lab-cli fuzz_seeds [JSON]           Run checkpoint-pooled MassFuzzer");
        }
        Some(other) => {
            let _ = write_envelope(
                &mut stdout,
                None,
                Err(format!("unknown subcommand `{other}` (use --serve, info, eval_batch, evolve_structural, fuzz_seeds)")),
            );
            std::process::exit(1);
        }
    }
}
