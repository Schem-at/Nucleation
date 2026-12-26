//! Evolutionary / genetic redstone circuit optimizer built on top of
//! persistent thread-local checkpoint pooling ([`PooledPopulationEvaluator`])
//! and 64-lane bit-sliced SIMD evaluation ([`crate::simd_batch::SimdCircuit`]).
//!
//! Automatically discovers tunable circuit timing/mode parameters (repeater
//! delays `1..=4`, and optionally comparator modes `compare`/`subtract`) from
//! any [`Simulation`] without prior circuit knowledge, then searches across CPU
//! cores using zero-allocation checkpoint restoration (or 64-lane bit-sliced
//! SIMD for pure logic circuits) to:
//!
//! - repair mistimed / broken circuits so every [`crate::Check`] passes, and
//! - minimize settle latency (ticks) and unnecessary edits once passing.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use mc_tick::{intern_companions, register_all_at, Bounds, Pos, Simulation, StateId};
use serde::{Deserialize, Serialize};

use crate::check::{Baseline, CheckSet};
use crate::scenario::{execute_scenario, RunSummary, Scenario};
use crate::simd_batch::{eval_genomes_simd_parallel, SimdCircuit};

/// Category of tunable redstone block parameter discovered in a circuit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeneKind {
    /// A `minecraft:repeater` whose `delay` property can vary over `1..=4`.
    RepeaterDelay,
    /// A `minecraft:comparator` whose `mode` property can toggle between
    /// `compare` and `subtract`.
    ComparatorMode,
}

/// One tunable block discovered automatically by [`GeneSpace::discover`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gene {
    /// Local `[x, y, z]` coordinates inside the simulation world.
    pub pos: [i32; 3],
    /// Parameter family (`repeater_delay` or `comparator_mode`).
    pub kind: GeneKind,
    /// Index into [`Self::variants`] matching the original schematic state.
    pub original: usize,
    /// Valid Minecraft block-state descriptors for every allele of this gene.
    pub variants: Vec<String>,
}

/// Complete searchable parameter space discovered from a circuit.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GeneSpace {
    /// Ordered list of discovered tunable genes (sorted by `(x, y, z)`).
    pub genes: Vec<Gene>,
}

/// Compact candidate genome: one allele index per [`Gene`] in [`GeneSpace`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Genome {
    /// Allele index (`0..gene.variants.len()`) for each gene.
    pub alleles: Vec<u8>,
}

/// One concrete block-state change between the baseline circuit and a winning genome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneChange {
    /// Local `[x, y, z]` coordinates in the simulation world.
    pub pos: [i32; 3],
    /// Parameter family that was tuned.
    pub kind: GeneKind,
    /// Original block-state descriptor.
    pub from: String,
    /// Tuned block-state descriptor.
    pub to: String,
}

impl GeneSpace {
    /// Automatically discover all tunable repeaters (and optionally comparators)
    /// in `sim`, sorted deterministically by `(x, y, z)`.
    pub fn discover(sim: &Simulation, include_comparators: bool) -> Self {
        let mut items: Vec<(Pos, String)> = sim
            .world()
            .iter_non_air()
            .filter_map(|(pos, sid)| {
                let desc = sim.registry().descriptor(sid)?;
                if desc.starts_with("minecraft:repeater")
                    || (include_comparators && desc.starts_with("minecraft:comparator"))
                {
                    Some((pos, desc.to_string()))
                } else {
                    None
                }
            })
            .collect();
        items.sort_by_key(|(p, _)| (p.x, p.y, p.z));

        let mut genes = Vec::with_capacity(items.len());
        for (pos, desc) in items {
            if let Some(gene) = build_gene(pos, &desc) {
                genes.push(gene);
            }
        }
        Self { genes }
    }

    /// Number of discovered tunable genes.
    pub fn len(&self) -> usize {
        self.genes.len()
    }

    /// Whether no tunable genes were found.
    pub fn is_empty(&self) -> bool {
        self.genes.is_empty()
    }

    /// Construct the untouched baseline [`Genome`].
    pub fn baseline_genome(&self) -> Genome {
        Genome {
            alleles: self.genes.iter().map(|g| g.original as u8).collect(),
        }
    }

    /// Pre-intern every variant descriptor in `sim` and re-register behaviours
    /// once so subsequent [`Self::apply_resolved`] calls are pure O(genes) block
    /// writes with zero registry mutation or allocation.
    pub fn prepare_simulation(&self, sim: &mut Simulation, origin: [i32; 3]) -> Vec<Vec<StateId>> {
        let mut added_any = false;
        let mut resolved = Vec::with_capacity(self.genes.len());
        for gene in &self.genes {
            let mut ids = Vec::with_capacity(gene.variants.len());
            for desc in &gene.variants {
                if let Some(id) = sim.registry().get(desc) {
                    ids.push(id);
                } else if let Ok(id) = sim.registry_mut().intern(desc) {
                    added_any = true;
                    ids.push(id);
                }
            }
            resolved.push(ids);
        }
        if added_any {
            intern_companions(sim.registry_mut());
            let mut table = std::mem::take(sim.behaviours_mut());
            register_all_at(
                sim.registry_mut(),
                &mut table,
                Pos::new(origin[0], origin[1], origin[2]),
            );
            *sim.behaviours_mut() = table;
        }
        resolved
    }

    /// Patch `sim` in-place with `genome` using pre-resolved [`StateId`]s.
    pub fn apply_resolved(&self, sim: &mut Simulation, resolved: &[Vec<StateId>], genome: &Genome) {
        for (idx, gene) in self.genes.iter().enumerate() {
            let allele = genome.alleles.get(idx).copied().unwrap_or(gene.original as u8) as usize;
            if let Some(&sid) = resolved.get(idx).and_then(|v| v.get(allele)) {
                sim.world_mut()
                    .set(Pos::new(gene.pos[0], gene.pos[1], gene.pos[2]), sid);
            }
        }
    }

    /// Compute the exact list of block-state changes between the baseline and `genome`.
    pub fn diff(&self, genome: &Genome) -> Vec<GeneChange> {
        let mut changes = Vec::new();
        for (idx, gene) in self.genes.iter().enumerate() {
            let allele = genome.alleles.get(idx).copied().unwrap_or(gene.original as u8) as usize;
            if allele != gene.original {
                if let (Some(from), Some(to)) =
                    (gene.variants.get(gene.original), gene.variants.get(allele))
                {
                    changes.push(GeneChange {
                        pos: gene.pos,
                        kind: gene.kind,
                        from: from.clone(),
                        to: to.clone(),
                    });
                }
            }
        }
        changes
    }

    /// Count how many genes differ from the baseline.
    pub fn mutations_from_base(&self, genome: &Genome) -> usize {
        self.genes
            .iter()
            .enumerate()
            .filter(|(idx, g)| {
                genome
                    .alleles
                    .get(*idx)
                    .map(|&a| usize::from(a) != g.original)
                    .unwrap_or(false)
            })
            .count()
    }

    /// Sum of repeater delay values (`1..=4`) across all repeater genes.
    pub fn delay_sum(&self, genome: &Genome) -> u32 {
        self.genes
            .iter()
            .enumerate()
            .filter(|(_, g)| g.kind == GeneKind::RepeaterDelay)
            .map(|(idx, g)| {
                u32::from(
                    genome
                        .alleles
                        .get(idx)
                        .copied()
                        .unwrap_or(g.original as u8),
                ) + 1
            })
            .sum()
    }
}

fn build_gene(pos: Pos, desc: &str) -> Option<Gene> {
    let (name, props_raw) = match desc.split_once('[') {
        Some((n, rest)) => (n, rest.strip_suffix(']').unwrap_or(rest)),
        None => (desc, ""),
    };
    let mut props: Vec<(String, String)> = props_raw
        .split(',')
        .filter_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect();

    let rebuild = |key: &str, new_val: &str, base: &[(String, String)]| -> String {
        let mut replaced = false;
        let mut out_props: Vec<String> = Vec::with_capacity(base.len() + 1);
        for (k, v) in base {
            if k == key {
                out_props.push(format!("{k}={new_val}"));
                replaced = true;
            } else {
                out_props.push(format!("{k}={v}"));
            }
        }
        if !replaced {
            out_props.push(format!("{key}={new_val}"));
            out_props.sort();
        }
        format!("{name}[{}]", out_props.join(","))
    };

    if name == "minecraft:repeater" {
        let cur_delay: usize = props
            .iter()
            .find(|(k, _)| k == "delay")
            .and_then(|(_, v)| v.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 4);
        if !props.iter().any(|(k, _)| k == "delay") {
            props.push(("delay".into(), cur_delay.to_string()));
            props.sort_by(|a, b| a.0.cmp(&b.0));
        }
        let variants = (1..=4).map(|d| rebuild("delay", &d.to_string(), &props)).collect();
        return Some(Gene {
            pos: [pos.x, pos.y, pos.z],
            kind: GeneKind::RepeaterDelay,
            original: cur_delay - 1,
            variants,
        });
    }

    if name == "minecraft:comparator" {
        let cur_mode = props
            .iter()
            .find(|(k, _)| k == "mode")
            .map(|(_, v)| v.as_str())
            .unwrap_or("compare");
        let original = usize::from(cur_mode == "subtract");
        let variants = vec![
            rebuild("mode", "compare", &props),
            rebuild("mode", "subtract", &props),
        ];
        return Some(Gene {
            pos: [pos.x, pos.y, pos.z],
            kind: GeneKind::ComparatorMode,
            original,
            variants,
        });
    }

    None
}

/// Hyperparameters controlling [`EvolutionEngine`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvolutionConfig {
    /// Candidate genomes per generation (default `48`).
    pub population: usize,
    /// Number of evolutionary generations to run (default `20`).
    pub generations: usize,
    /// Top candidates preserved verbatim each generation (default `4`).
    pub elitism: usize,
    /// Tournament size for parent selection (default `3`).
    pub tournament_size: usize,
    /// Probability of uniform crossover between two parents (default `0.65`).
    pub crossover_rate: f64,
    /// Per-gene mutation probability (automatically floored so at least ~1 gene
    /// mutates on average in large circuits; default `0.15`).
    pub mutation_rate: f64,
    /// Deterministic PRNG seed for reproducible optimization runs.
    pub seed: u64,
    /// Worker thread count (`0` = all available hardware threads).
    pub threads: usize,
    /// Also include comparator `compare`/`subtract` mode genes (default `false`).
    pub include_comparators: bool,
    /// Penalty per settle tick (higher favors faster settling; default `100.0`).
    pub latency_weight: f64,
    /// Penalty per mutated gene (tie-breaker favoring minimal edits; default `0.5`).
    pub parsimony_weight: f64,
    /// Enable opt-in fast wire-network collapsing during evolution (default `false`).
    pub fast_wire: bool,
}

impl Default for EvolutionConfig {
    fn default() -> Self {
        Self {
            population: 48,
            generations: 20,
            elitism: 4,
            tournament_size: 3,
            crossover_rate: 0.65,
            mutation_rate: 0.15,
            seed: 0x4E55_434C_4541_5445,
            threads: 0,
            include_comparators: false,
            latency_weight: 100.0,
            parsimony_weight: 0.5,
            fast_wire: false,
        }
    }
}

/// Fitness breakdown for a single evaluated candidate genome.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateScore {
    /// Scalar fitness score (higher is better).
    pub fitness: f64,
    /// Number of scenarios that passed every check in the [`CheckSet`].
    pub passed_scenarios: usize,
    /// Total number of scenarios evaluated.
    pub total_scenarios: usize,
    /// Sum of post-warmup ticks simulated across all scenarios.
    pub total_settle_ticks: u64,
    /// Number of genes differing from the untouched baseline.
    pub mutations_from_base: usize,
    /// Sum of repeater delays (`1..=4`) across all repeater genes.
    pub delay_sum: u32,
}

impl CandidateScore {
    /// Whether this candidate passed 100% of evaluated scenarios.
    pub fn all_passed(&self) -> bool {
        self.passed_scenarios == self.total_scenarios
    }
}

/// Per-generation progress record in [`EvolutionReport::history`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GenerationSummary {
    /// Zero-based generation index.
    pub generation: usize,
    /// Best scalar fitness seen so far.
    pub best_fitness: f64,
    /// Scenarios passed by the current champion.
    pub best_passed: usize,
    /// Total scenarios evaluated per candidate.
    pub total_scenarios: usize,
    /// Total settle ticks of the current champion.
    pub best_settle_ticks: u64,
    /// Number of mutated genes in the current champion.
    pub best_mutations: usize,
    /// New uncached unique genomes simulated in this generation.
    pub unique_evaluated: usize,
}

/// Final telemetry and winning patch produced by [`EvolutionEngine::evolve`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvolutionReport {
    /// Number of tunable genes discovered in the circuit.
    pub gene_count: usize,
    /// Number of generations executed.
    pub generations_run: usize,
    /// Total unique candidate simulations executed across all generations.
    pub total_evaluations: usize,
    /// Aggregate game ticks simulated across all workers and generations.
    pub total_ticks_simulated: u64,
    /// Total wall-clock duration in milliseconds.
    pub elapsed_ms: f64,
    /// Unique candidate evaluations per wall-clock second.
    pub evals_per_sec: f64,
    /// Aggregate simulated ticks per wall-clock second across CPU cores.
    pub aggregate_tps: f64,
    /// Score of the untouched baseline circuit.
    pub baseline: CandidateScore,
    /// Score of the best evolved circuit found.
    pub best: CandidateScore,
    /// Winning genome alleles.
    pub best_genome: Genome,
    /// Exact list of block-state edits from baseline to best.
    pub changes: Vec<GeneChange>,
    /// Per-generation convergence trace.
    pub history: Vec<GenerationSummary>,
}

/// One lever input event applied across all 64 SIMD lanes at `tick`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimdTimedInput {
    /// Tick offset when this lever state change fires.
    pub tick: u64,
    /// Input lever index into [`SimdCircuit::input_positions`].
    pub input_index: usize,
    /// Target lever state (`true` = powered, `false` = unpowered).
    pub powered: bool,
}

/// Expected output probe state verified at the end of a [`SimdEvalScenario`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimdOutputExpectation {
    /// Output probe index into [`SimdCircuit::output_positions`].
    pub output_index: usize,
    /// Expected boolean state (`true` = powered/lit, `false` = unpowered).
    pub expected_on: bool,
}

/// Self-contained timed logic scenario evaluated 64 genomes simultaneously in
/// [`EvolutionEngine::evolve_simd`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimdEvalScenario {
    /// Timed lever input events (sorted automatically before execution).
    pub inputs: Vec<SimdTimedInput>,
    /// Maximum game ticks to advance after the final input event.
    pub settle_ticks: u64,
    /// Require the circuit to settle (reach quiescence) within `settle_ticks`.
    pub require_settle: bool,
    /// Expected post-settle output probe states.
    pub expected_outputs: Vec<SimdOutputExpectation>,
}

/// Persistent multi-core thread-local checkpoint pool for evaluating batches of
/// arbitrary structural or parametric variants across many GA/ML generations
/// with zero per-generation [`Simulation`] reconstruction.
#[derive(Debug, Clone, Copy)]
pub struct PooledPopulationEvaluator {
    threads: usize,
}

impl Default for PooledPopulationEvaluator {
    fn default() -> Self {
        Self::new(0)
    }
}

impl PooledPopulationEvaluator {
    /// Create a persistent evaluator pool (`threads == 0` uses all available CPU cores).
    pub fn new(threads: usize) -> Self {
        let workers = if threads == 0 {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
        } else {
            threads
        }
        .clamp(1, crate::MAX_THREADS);
        Self { threads: workers }
    }

    /// Number of persistent worker threads managed by this pool.
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Launch a scoped worker pool where each thread runs `init_worker()`
    /// **once** (e.g. building its own [`Simulation`] + [`mc_tick::Checkpoint`]),
    /// then executes `driver` which may call [`PooledBatchHandle::eval_batch`]
    /// repeatedly across any number of generations.
    pub fn run_session<W, V, T, R, Init, Eval, Driver>(
        &self,
        init_worker: Init,
        eval_variant: Eval,
        driver: Driver,
    ) -> R
    where
        V: Send + Sync,
        T: Send,
        Init: Fn() -> W + Sync,
        Eval: Fn(&mut W, &V) -> T + Sync,
        Driver: FnOnce(&mut PooledBatchHandle<'_, V, T>) -> R,
    {
        struct BatchState<V, T> {
            epoch: u64,
            shutdown: bool,
            items: Arc<[V]>,
            results: Vec<Option<T>>,
            remaining_workers: usize,
        }

        let workers = self.threads;
        let state = Mutex::new(BatchState::<V, T> {
            epoch: 0,
            shutdown: false,
            items: Arc::from(Vec::new()),
            results: Vec::new(),
            remaining_workers: 0,
        });
        let next_idx = AtomicUsize::new(0);
        let work_cv = Condvar::new();
        let done_cv = Condvar::new();

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut worker_state = init_worker();
                    let mut seen_epoch = 0u64;
                    let mut local_out: Vec<(usize, T)> = Vec::new();

                    loop {
                        let (epoch, items) = {
                            let mut guard = state.lock().expect("pool lock poisoned");
                            while !guard.shutdown && guard.epoch == seen_epoch {
                                guard = work_cv.wait(guard).expect("pool condvar poisoned");
                            }
                            if guard.shutdown {
                                break;
                            }
                            (guard.epoch, Arc::clone(&guard.items))
                        };
                        seen_epoch = epoch;
                        local_out.clear();

                        let len = items.len();
                        loop {
                            let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                            if idx >= len {
                                break;
                            }
                            let val = eval_variant(&mut worker_state, &items[idx]);
                            local_out.push((idx, val));
                        }

                        let mut guard = state.lock().expect("pool lock poisoned");
                        for (idx, val) in local_out.drain(..) {
                            guard.results[idx] = Some(val);
                        }
                        guard.remaining_workers -= 1;
                        if guard.remaining_workers == 0 {
                            done_cv.notify_one();
                        }
                    }
                });
            }

            let mut submit = |variants: Vec<V>| -> Vec<T> {
                let n = variants.len();
                if n == 0 {
                    return Vec::new();
                }
                let mut results = Vec::with_capacity(n);
                results.resize_with(n, || None);
                {
                    let mut guard = state.lock().expect("pool lock poisoned");
                    guard.items = Arc::from(variants);
                    guard.results = results;
                    guard.remaining_workers = workers;
                    next_idx.store(0, Ordering::Release);
                    guard.epoch += 1;
                    work_cv.notify_all();

                    while guard.remaining_workers > 0 {
                        guard = done_cv.wait(guard).expect("pool condvar poisoned");
                    }
                    let done = std::mem::take(&mut guard.results);
                    guard.items = Arc::from(Vec::new());
                    done.into_iter()
                        .map(|opt| opt.expect("missing pooled worker outcome"))
                        .collect()
                }
            };

            struct ShutdownGuard<'a, V, T> {
                state: &'a Mutex<BatchState<V, T>>,
                work_cv: &'a Condvar,
            }
            impl<V, T> Drop for ShutdownGuard<'_, V, T> {
                fn drop(&mut self) {
                    if let Ok(mut guard) = self.state.lock() {
                        guard.shutdown = true;
                        self.work_cv.notify_all();
                    }
                }
            }
            let _guard = ShutdownGuard {
                state: &state,
                work_cv: &work_cv,
            };

            let mut handle = PooledBatchHandle {
                submit: &mut submit,
            };
            driver(&mut handle)
        })
    }
}

/// Handle passed to the driver closure inside
/// [`PooledPopulationEvaluator::run_session`] for submitting multi-generation
/// evaluation batches.
pub struct PooledBatchHandle<'a, V, T> {
    submit: &'a mut dyn FnMut(Vec<V>) -> Vec<T>,
}

impl<V, T> PooledBatchHandle<'_, V, T> {
    /// Evaluate `variants` in parallel across all persistent worker threads,
    /// returning outputs in exact input order.
    pub fn eval_batch(&mut self, variants: Vec<V>) -> Vec<T> {
        (self.submit)(variants)
    }
}

/// Parallel elitist genetic algorithm engine powered by persistent thread-local
/// checkpoint pooling ([`PooledPopulationEvaluator`]) and optional 64-lane
/// bit-sliced SIMD evaluation ([`Self::evolve_simd`]).
pub struct EvolutionEngine {
    config: EvolutionConfig,
}

impl EvolutionEngine {
    /// Create a new evolutionary optimizer with the given [`EvolutionConfig`].
    pub fn new(config: EvolutionConfig) -> Self {
        Self { config }
    }

    /// Evolve a circuit against one or more [`Scenario`]s and a [`CheckSet`].
    ///
    /// `make_sim` builds a fresh `(Simulation, Bounds)` for a given world origin
    /// **once per worker thread for the entire evolution run**, reusing each
    /// thread's [`mc_tick::Checkpoint`] and pre-resolved [`StateId`] tables
    /// across every generation and candidate.
    pub fn evolve<MakeSim>(
        &self,
        scenarios: &[Scenario],
        checks: &CheckSet,
        make_sim: MakeSim,
    ) -> EvolutionReport
    where
        MakeSim: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
    {
        self.evolve_with_bonus(scenarios, checks, make_sim, |_, _| 0.0)
    }

    /// Same as [`Self::evolve`], plus a caller-defined `bonus` objective term
    /// added per scenario (e.g. rewarding a target output signal strength,
    /// comparator readout, or open-door block count).
    pub fn evolve_with_bonus<MakeSim, Bonus>(
        &self,
        scenarios: &[Scenario],
        checks: &CheckSet,
        make_sim: MakeSim,
        bonus: Bonus,
    ) -> EvolutionReport
    where
        MakeSim: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
        Bonus: Fn(&Simulation, &RunSummary) -> f64 + Sync,
    {
        let t0 = Instant::now();
        let base_origin = scenarios.first().map(|s| s.origin).unwrap_or([0, 0, 0]);
        let (probe_sim, bounds) = make_sim(base_origin);
        let space = GeneSpace::discover(&probe_sim, self.config.include_comparators);
        let baseline_genome = space.baseline_genome();

        let pool = PooledPopulationEvaluator::new(self.config.threads);
        let fast_wire = self.config.fast_wire;
        let cfg = &self.config;

        pool.run_session(
            || {
                let (mut sim, _) = make_sim(base_origin);
                sim.world_mut().set_live_wire_plans(true);
                if fast_wire {
                    sim.set_fast_wire(true);
                }
                let resolved = space.prepare_simulation(&mut sim, base_origin);
                let base_cp = sim.checkpoint();
                (sim, base_cp, resolved)
            },
            |(sim, base_cp, resolved), genome: &Genome| {
                sim.restore(base_cp);
                let mut passed = 0usize;
                let mut ticks_sum = 0u64;
                let mut bonus_sum = 0.0f64;

                for (s_idx, scenario) in scenarios.iter().enumerate() {
                    if s_idx > 0 {
                        sim.restore(base_cp);
                    }
                    space.apply_resolved(sim, resolved, genome);
                    if let Some(seed) = scenario.rng_seed {
                        sim.set_rng_seed(seed);
                    }
                    if scenario.warmup_ticks > 0 {
                        let _ = sim.run_until_quiescent(scenario.warmup_ticks);
                    }
                    let baseline = Baseline::capture(sim, bounds);
                    let summary = execute_scenario(sim, scenario);
                    ticks_sum += summary.ticks_run;
                    bonus_sum += bonus(sim, &summary);
                    if checks.verify(sim, &baseline, &summary).is_ok() {
                        passed += 1;
                    }
                }

                let mutations = space.mutations_from_base(genome);
                let delay_sum = space.delay_sum(genome);
                let fitness = compute_fitness(
                    passed,
                    scenarios.len(),
                    ticks_sum,
                    mutations,
                    delay_sum,
                    bonus_sum,
                    cfg,
                );
                (
                    ticks_sum,
                    CandidateScore {
                        fitness,
                        passed_scenarios: passed,
                        total_scenarios: scenarios.len(),
                        total_settle_ticks: ticks_sum,
                        mutations_from_base: mutations,
                        delay_sum,
                    },
                )
            },
            |handle| {
                self.run_ga_loop(&space, baseline_genome, t0, |uncached| {
                    let outcomes = handle.eval_batch(uncached);
                    let mut ticks = 0u64;
                    let mut scores = Vec::with_capacity(outcomes.len());
                    for (t, score) in outcomes {
                        ticks += t;
                        scores.push(score);
                    }
                    (ticks, scores)
                })
            },
        )
    }

    /// Evolve repeater delays and/or comparator modes using the 64-lane
    /// bit-sliced SIMD evaluator ([`SimdCircuit`]), evaluating **64 distinct
    /// candidate genomes simultaneously per CPU core**!
    ///
    /// When built with the default `jit` feature, compiles [`SimdCircuit`] once
    /// to native Cranelift machine code ([`crate::jit_simd::JitSimdCircuit`])
    /// and reuses persistent per-thread native states across all generations,
    /// falling back transparently to the pure-Rust SIMD interpreter on failure.
    pub fn evolve_simd(
        &self,
        circuit: &SimdCircuit,
        space: &GeneSpace,
        scenarios: &[SimdEvalScenario],
    ) -> EvolutionReport {
        #[cfg(feature = "jit")]
        {
            if let Ok(jit) = circuit.compile_jit() {
                return self.evolve_simd_jit(&jit, space, scenarios);
            }
        }
        self.evolve_simd_interpreter(circuit, space, scenarios)
    }

    /// Evolve using a pre-compiled native Cranelift [`crate::jit_simd::JitSimdCircuit`],
    /// reusing persistent thread-local native states across all generations.
    ///
    /// Uses 256-lane `2 × I64X2` NEON/SSE2 native execution directly on the
    /// calling thread when `uncached.len() <= 256` (zero thread-pool wakeups!)
    /// and scales across persistent multi-core worker threads for larger
    /// populations.
    #[cfg(feature = "jit")]
    pub fn evolve_simd_jit(
        &self,
        jit: &crate::jit_simd::JitSimdCircuit,
        space: &GeneSpace,
        scenarios: &[SimdEvalScenario],
    ) -> EvolutionReport {
        let t0 = Instant::now();
        let baseline_genome = space.baseline_genome();
        let cfg = &self.config;
        let bound = jit.bind_gene_space(space);

        let prepared: Vec<(Vec<SimdTimedInput>, u64, bool, &[SimdOutputExpectation])> = scenarios
            .iter()
            .map(|s| {
                let mut ins = s.inputs.clone();
                ins.sort_by_key(|a| a.tick);
                (
                    ins,
                    s.settle_ticks,
                    s.require_settle,
                    s.expected_outputs.as_slice(),
                )
            })
            .collect();

        let eval_chunk_256 =
            |state: &mut crate::jit_simd::JitSeqState256, chunk: &[Genome]| -> Vec<(u64, CandidateScore)> {
                let active = chunk.len().min(256);
                state.reset(jit);
                state.load_genomes_bound(&bound, &chunk[..active]);

                let mut passed_counts = [0usize; 256];
                let mut settle_ticks_sum = [0u64; 256];
                let mut sim_ticks_sum = [0u64; 256];

                for (s_idx, (inputs, settle_budget, require_settle, expected)) in
                    prepared.iter().enumerate()
                {
                    if s_idx > 0 {
                        state.reset_keep_mutations(jit);
                    }

                    let mut elapsed = 0u64;
                    let mut last_active_tick = [0u64; 256];

                    for ev in inputs {
                        if ev.tick > elapsed {
                            let gap = ev.tick - elapsed;
                            state.run_exact_into(jit, gap, elapsed, &mut last_active_tick);
                            elapsed = ev.tick;
                        }
                        let mask = if ev.powered { [!0u64; 4] } else { [0u64; 4] };
                        state.set_input_256(jit, ev.input_index, mask);
                    }

                    let mut remaining_mask = [!0u64; 4];
                    let settle_start = elapsed;
                    let settle_steps_run = state.run_until_quiescent_into(
                        jit,
                        *settle_budget,
                        settle_start,
                        &mut last_active_tick,
                    );

                    let still_pending = state.pending_lanes();
                    if *require_settle {
                        for (rem, &pend) in remaining_mask.iter_mut().zip(&still_pending) {
                            *rem &= !pend;
                        }
                    }

                    for exp in *expected {
                        let actual = state.output_256(jit, exp.output_index);
                        for (rem, &act) in remaining_mask.iter_mut().zip(&actual) {
                            *rem &= if exp.expected_on { act } else { !act };
                        }
                    }

                    for lane in 0..active {
                        let bank = lane >> 6;
                        let bit = lane & 63;
                        if ((remaining_mask[bank] >> bit) & 1) != 0 {
                            passed_counts[lane] += 1;
                        }
                        let lane_ticks = if ((still_pending[bank] >> bit) & 1) != 0 {
                            settle_start + *settle_budget
                        } else if last_active_tick[lane] > 0 {
                            last_active_tick[lane]
                        } else {
                            settle_start + settle_steps_run
                        };
                        settle_ticks_sum[lane] += lane_ticks;
                        sim_ticks_sum[lane] += settle_start + settle_steps_run;
                    }
                }

                (0..active)
                    .map(|lane| {
                        let genome = &chunk[lane];
                        let mutations = space.mutations_from_base(genome);
                        let delay_sum = space.delay_sum(genome);
                        let fitness = compute_fitness(
                            passed_counts[lane],
                            prepared.len(),
                            settle_ticks_sum[lane],
                            mutations,
                            delay_sum,
                            0.0,
                            cfg,
                        );
                        (
                            sim_ticks_sum[lane],
                            CandidateScore {
                                fitness,
                                passed_scenarios: passed_counts[lane],
                                total_scenarios: prepared.len(),
                                total_settle_ticks: settle_ticks_sum[lane],
                                mutations_from_base: mutations,
                                delay_sum,
                            },
                        )
                    })
                    .collect()
            };

        let pop_chunks = cfg.population.max(4).div_ceil(256);
        let hw = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let want_threads = if cfg.threads == 0 { hw } else { cfg.threads };
        let effective_workers = want_threads.min(pop_chunks).max(1);

        if effective_workers == 1 {
            let mut state = jit.new_seq_state_256();
            return self.run_ga_loop(space, baseline_genome, t0, |uncached| {
                let mut total_t = 0u64;
                let mut scores = Vec::with_capacity(uncached.len());
                for chunk in uncached.chunks(256) {
                    for (t, score) in eval_chunk_256(&mut state, chunk) {
                        total_t += t;
                        scores.push(score);
                    }
                }
                (total_t, scores)
            });
        }

        let pool = PooledPopulationEvaluator::new(effective_workers);
        let mut local_state = jit.new_seq_state_256();
        pool.run_session(
            || jit.new_seq_state_256(),
            |state, chunk: &Vec<Genome>| eval_chunk_256(state, chunk),
            |handle| {
                self.run_ga_loop(space, baseline_genome, t0, |uncached| {
                    if uncached.len() <= 256 {
                        let mut total_t = 0u64;
                        let mut scores = Vec::with_capacity(uncached.len());
                        for (t, score) in eval_chunk_256(&mut local_state, &uncached) {
                            total_t += t;
                            scores.push(score);
                        }
                        return (total_t, scores);
                    }
                    let chunks: Vec<Vec<Genome>> =
                        uncached.chunks(256).map(|c| c.to_vec()).collect();
                    let outcomes = handle.eval_batch(chunks);
                    let mut total_t = 0u64;
                    let mut scores = Vec::with_capacity(uncached.len());
                    for chunk_res in outcomes {
                        for (t, score) in chunk_res {
                            total_t += t;
                            scores.push(score);
                        }
                    }
                    (total_t, scores)
                })
            },
        )
    }

    /// Pure-Rust 64-lane SIMD interpreter GA loop (used as fallback when the
    /// `jit` feature is disabled or for direct interpreter-vs-JIT comparisons).
    pub fn evolve_simd_interpreter(
        &self,
        circuit: &SimdCircuit,
        space: &GeneSpace,
        scenarios: &[SimdEvalScenario],
    ) -> EvolutionReport {
        let t0 = Instant::now();
        let baseline_genome = space.baseline_genome();
        let cfg = &self.config;
        let threads = cfg.threads;

        // Pre-sort each scenario's timed inputs once.
        let prepared: Vec<(Vec<SimdTimedInput>, u64, bool, &[SimdOutputExpectation])> = scenarios
            .iter()
            .map(|s| {
                let mut ins = s.inputs.clone();
                ins.sort_by_key(|a| a.tick);
                (
                    ins,
                    s.settle_ticks,
                    s.require_settle,
                    s.expected_outputs.as_slice(),
                )
            })
            .collect();

        self.run_ga_loop(space, baseline_genome, t0, |uncached| {
            let chunk_scores: Vec<(u64, CandidateScore)> = eval_genomes_simd_parallel(
                circuit,
                space,
                &uncached,
                threads,
                |circ, state, active| {
                    let mut passed_counts = [0usize; 64];
                    let mut settle_ticks_sum = [0u64; 64];
                    let mut sim_ticks_sum = [0u64; 64];

                    for (s_idx, (inputs, settle_budget, require_settle, expected)) in
                        prepared.iter().enumerate()
                    {
                        if s_idx > 0 {
                            state.reset_keep_mutations(circ);
                        }

                        let mut elapsed = 0u64;
                        let mut last_active_tick = [0u64; 64];

                        for ev in inputs {
                            if ev.tick > elapsed {
                                let gap = ev.tick - elapsed;
                                for _ in 0..gap {
                                    let act = state.step(circ);
                                    elapsed += 1;
                                    if act != 0 {
                                        let mut bits = act;
                                        while bits != 0 {
                                            let lane = bits.trailing_zeros() as usize;
                                            last_active_tick[lane] = elapsed;
                                            bits &= bits - 1;
                                        }
                                    }
                                }
                            }
                            let mask = if ev.powered { !0u64 } else { 0u64 };
                            state.set_input_mask(circ, ev.input_index, mask);
                        }

                        let mut remaining_mask = !0u64;
                        let settle_start = elapsed;
                        let mut settle_steps_run = 0u64;
                        for _ in 0..*settle_budget {
                            if state.is_all_quiescent() {
                                break;
                            }
                            let act = state.step(circ);
                            elapsed += 1;
                            settle_steps_run += 1;
                            if act != 0 {
                                let mut bits = act;
                                while bits != 0 {
                                    let lane = bits.trailing_zeros() as usize;
                                    last_active_tick[lane] = elapsed;
                                    bits &= bits - 1;
                                }
                            }
                        }

                        let still_pending = state.pending_lanes();
                        if *require_settle {
                            remaining_mask &= !still_pending;
                        }

                        for exp in *expected {
                            let actual = state.output_mask(circ, exp.output_index);
                            let ok = if exp.expected_on { actual } else { !actual };
                            remaining_mask &= ok;
                        }

                        for lane in 0..active {
                            if ((remaining_mask >> lane) & 1) != 0 {
                                passed_counts[lane] += 1;
                            }
                            let lane_ticks = if ((still_pending >> lane) & 1) != 0 {
                                settle_start + *settle_budget
                            } else if last_active_tick[lane] > 0 {
                                last_active_tick[lane]
                            } else {
                                settle_start + settle_steps_run
                            };
                            settle_ticks_sum[lane] += lane_ticks;
                            sim_ticks_sum[lane] += settle_start + settle_steps_run;
                        }
                    }

                    (0..active)
                        .map(|lane| {
                            (
                                sim_ticks_sum[lane],
                                CandidateScore {
                                    fitness: 0.0,
                                    passed_scenarios: passed_counts[lane],
                                    total_scenarios: prepared.len(),
                                    total_settle_ticks: settle_ticks_sum[lane],
                                    mutations_from_base: 0,
                                    delay_sum: 0,
                                },
                            )
                        })
                        .collect()
                },
            );

            let mut total_t = 0u64;
            let mut scores = Vec::with_capacity(uncached.len());
            for (genome, (t, mut score)) in uncached.iter().zip(chunk_scores) {
                total_t += t;
                let mutations = space.mutations_from_base(genome);
                let delay_sum = space.delay_sum(genome);
                score.mutations_from_base = mutations;
                score.delay_sum = delay_sum;
                score.fitness = compute_fitness(
                    score.passed_scenarios,
                    score.total_scenarios,
                    score.total_settle_ticks,
                    mutations,
                    delay_sum,
                    0.0,
                    cfg,
                );
                scores.push(score);
            }
            (total_t, scores)
        })
    }

    fn run_ga_loop<EvalBatch>(
        &self,
        space: &GeneSpace,
        baseline_genome: Genome,
        t0: Instant,
        mut eval_uncached: EvalBatch,
    ) -> EvolutionReport
    where
        EvalBatch: FnMut(Vec<Genome>) -> (u64, Vec<CandidateScore>),
    {
        let mut cache: HashMap<Genome, CandidateScore> = HashMap::new();
        let mut total_evals = 0usize;
        let mut total_ticks = 0u64;

        let mut eval_batch = |batch: &[Genome],
                              cache: &mut HashMap<Genome, CandidateScore>,
                              total_evals: &mut usize,
                              total_ticks: &mut u64| {
            let mut uncached: Vec<Genome> = Vec::new();
            let mut seen: HashSet<&Genome> = HashSet::with_capacity(batch.len());
            for g in batch {
                if !cache.contains_key(g) && seen.insert(g) {
                    uncached.push(g.clone());
                }
            }
            if uncached.is_empty() {
                return 0usize;
            }
            let count = uncached.len();
            let (ticks, scores) = eval_uncached(uncached.clone());
            *total_evals += count;
            *total_ticks += ticks;
            for (genome, score) in uncached.into_iter().zip(scores) {
                cache.insert(genome, score);
            }
            count
        };

        // Always evaluate the untouched baseline first.
        eval_batch(
            std::slice::from_ref(&baseline_genome),
            &mut cache,
            &mut total_evals,
            &mut total_ticks,
        );
        let baseline_score = cache[&baseline_genome].clone();

        if space.is_empty() || self.config.generations == 0 {
            let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let secs = (elapsed_ms / 1000.0).max(1e-9);
            return EvolutionReport {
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
            };
        }

        let pop_size = self.config.population.max(4);
        let elitism = self.config.elitism.clamp(1, pop_size / 2);
        let eff_mut_rate = self
            .config
            .mutation_rate
            .max(1.25 / (space.len() as f64))
            .min(0.8);

        let mut rng = SplitMix64::new(self.config.seed);

        // Initial population: baseline + deterministic single-gene nudges + random variants.
        let mut population: Vec<Genome> = Vec::with_capacity(pop_size);
        population.push(baseline_genome.clone());
        // Seed one all-minimum-delay candidate (classic fast-path hypothesis!).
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
                1 + (rng.next_usize(3.min(space.len())))
            } else {
                1 + (rng.next_usize(space.len()))
            };
            for _ in 0..k_muts {
                let idx = rng.next_usize(space.len());
                mutate_gene(&mut g, idx, &space.genes[idx], &mut rng);
            }
            population.push(g);
        }

        let mut history = Vec::with_capacity(self.config.generations);
        let mut champion = baseline_genome.clone();
        let mut champion_score = baseline_score.clone();

        for gen in 0..self.config.generations {
            let unique_evaluated = eval_batch(&population, &mut cache, &mut total_evals, &mut total_ticks);

            // Rank population by fitness descending.
            population.sort_by(|a, b| {
                let fa = cache[a].fitness;
                let fb = cache[b].fitness;
                fb.total_cmp(&fa)
            });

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

            if gen + 1 == self.config.generations {
                break;
            }

            // Breed next generation: elites + tournament-selected crossover/mutation.
            let mut next_pop = Vec::with_capacity(pop_size);
            next_pop.push(champion.clone());
            for elite in population.iter().take(elitism) {
                if next_pop.len() < elitism && !next_pop.contains(elite) {
                    next_pop.push(elite.clone());
                }
            }
            while next_pop.len() < pop_size {
                let p1 = tournament_select(&population, &cache, self.config.tournament_size, &mut rng);
                let mut child = if rng.next_f64() < self.config.crossover_rate {
                    let p2 =
                        tournament_select(&population, &cache, self.config.tournament_size, &mut rng);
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

        EvolutionReport {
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
        }
    }
}

fn compute_fitness(
    passed: usize,
    total: usize,
    ticks_sum: u64,
    mutations: usize,
    delay_sum: u32,
    bonus: f64,
    cfg: &EvolutionConfig,
) -> f64 {
    let pass_score = if total == 0 || passed == total {
        1_000_000.0
    } else {
        100_000.0 * (passed as f64 / total as f64)
    };
    pass_score + bonus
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
    // 50% local ±1 nudge for repeaters, 50% uniform random jump across all alleles.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{FnCheck, MustSettle, NoRefusal};
    use crate::scenario::{Action, TimedAction};
    use mc_tick::{intern_companions, register_all_at, Bounds, Pos, Simulation};

    /// Build a 4-repeater chain set to conservative `delay=4` (32 game ticks
    /// total propagation!) driving a redstone lamp. Evolution should tighten
    /// all four repeaters down to `delay=1` (8 game ticks) while keeping the
    /// lamp reliably lit!
    fn make_slow_repeater_chain(origin: [i32; 3]) -> (Simulation, Bounds) {
        let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(7, 2, 2));
        let mut sim = Simulation::new(bounds);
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
        for x in 1..=6 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        for x in 2..=5 {
            sim.world_mut().set(Pos::new(x, 1, 1), rep4);
        }
        sim.world_mut().set(Pos::new(6, 1, 1), lamp);
        sim.discard_recording();
        (sim, bounds)
    }

    #[test]
    fn evolution_tightens_conservative_repeater_chain_to_minimum_latency() {
        let scenario = Scenario {
            origin: [0, 0, 0],
            warmup_ticks: 2,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 1] },
            }],
            settle_ticks: 60,
            stop_on_quiescent: true,
            ..Scenario::default()
        };
        let lamp_lit = FnCheck::new("lamp_lit", |sim, _base, _sum| {
            let sid = sim.world().get(Pos::new(6, 1, 1));
            let desc = sim.registry().descriptor(sid).unwrap_or("");
            if desc.contains("lit=true") {
                Ok(())
            } else {
                Err(format!("lamp stayed `{desc}`"))
            }
        });
        let checks = CheckSet::new()
            .with(NoRefusal)
            .with(MustSettle)
            .with(lamp_lit);

        let engine = EvolutionEngine::new(EvolutionConfig {
            population: 24,
            generations: 8,
            threads: 4,
            ..EvolutionConfig::default()
        });
        let report = engine.evolve(&[scenario], &checks, make_slow_repeater_chain);

        assert_eq!(report.gene_count, 4);
        assert!(report.baseline.all_passed());
        assert!(report.best.all_passed());
        assert!(
            report.best.total_settle_ticks < report.baseline.total_settle_ticks,
            "expected faster settle ticks: best={} vs baseline={}",
            report.best.total_settle_ticks,
            report.baseline.total_settle_ticks
        );
        assert_eq!(report.best.delay_sum, 4, "all 4 repeaters tightened to delay=1");
        assert_eq!(report.changes.len(), 4);
    }

    #[test]
    fn evolution_repairs_broken_timeout_circuit_into_passing_circuit() {
        // With settle_ticks=14, the baseline delay=4×4 chain (32 ticks) FAILS
        // MustSettle + lamp_lit; evolution must repair it to a working fast chain!
        let scenario = Scenario {
            origin: [0, 0, 0],
            warmup_ticks: 0,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 1] },
            }],
            settle_ticks: 14,
            stop_on_quiescent: true,
            ..Scenario::default()
        };
        let lamp_lit = FnCheck::new("lamp_lit", |sim, _base, _sum| {
            let sid = sim.world().get(Pos::new(6, 1, 1));
            let desc = sim.registry().descriptor(sid).unwrap_or("");
            if desc.contains("lit=true") {
                Ok(())
            } else {
                Err(format!("lamp stayed `{desc}`"))
            }
        });
        let checks = CheckSet::new()
            .with(NoRefusal)
            .with(MustSettle)
            .with(lamp_lit);

        let engine = EvolutionEngine::new(EvolutionConfig {
            population: 24,
            generations: 6,
            threads: 4,
            ..EvolutionConfig::default()
        });
        let report = engine.evolve(&[scenario], &checks, make_slow_repeater_chain);

        assert!(!report.baseline.all_passed(), "baseline should fail the 14-tick deadline");
        assert!(report.best.all_passed(), "evolved circuit should pass the 14-tick deadline");
        assert!(report.best.total_settle_ticks <= 14);
    }

    #[test]
    fn evolve_simd_tightens_and_repairs_repeater_chain_with_mc_tick_parity() {
        let (mut sim, _bounds) = make_slow_repeater_chain([0, 0, 0]);
        let space = GeneSpace::discover(&sim, false);
        let circuit =
            SimdCircuit::compile(&sim, &[Pos::new(1, 1, 1)], &[Pos::new(6, 1, 1)]).unwrap();

        let simd_scenario = SimdEvalScenario {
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

        let engine = EvolutionEngine::new(EvolutionConfig {
            population: 64,
            generations: 8,
            threads: 4,
            ..EvolutionConfig::default()
        });
        let report = engine.evolve_simd(&circuit, &space, &[simd_scenario]);
        assert!(!report.baseline.all_passed());
        assert!(report.best.all_passed());
        assert_eq!(report.best.delay_sum, 4, "all 4 repeaters tightened to delay=1");

        // Verify the SIMD-evolved winning genome passes on full vanilla mc-tick!
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        space.apply_resolved(&mut sim, &resolved, &report.best_genome);
        sim.use_block(Pos::new(1, 1, 1));
        let stop = sim.run_until_quiescent(14);
        assert_eq!(stop, mc_tick::StopReason::Quiescent);
        let desc = sim
            .registry()
            .descriptor(sim.world().get(Pos::new(6, 1, 1)))
            .unwrap();
        assert!(desc.contains("lit=true"));
    }

    #[test]
    fn pooled_population_evaluator_reuses_worker_state_across_generations() {
        use std::sync::atomic::AtomicUsize;
        let init_calls = AtomicUsize::new(0);
        let pool = PooledPopulationEvaluator::new(4);

        let sum = pool.run_session(
            || {
                init_calls.fetch_add(1, Ordering::Relaxed);
                make_slow_repeater_chain([0, 0, 0]).0
            },
            |_sim, &x: &usize| x * 2,
            |handle| {
                let mut total = 0usize;
                for gen in 0..5 {
                    let batch: Vec<usize> = (0..16).map(|i| gen * 16 + i).collect();
                    let out = handle.eval_batch(batch);
                    total += out.into_iter().sum::<usize>();
                }
                total
            },
        );
        // Built exactly 1 Simulation per worker thread across all 5 generations!
        assert_eq!(init_calls.load(Ordering::Relaxed), 4);
        let expected: usize = (0..80).map(|x| x * 2).sum();
        assert_eq!(sum, expected);
    }
}
