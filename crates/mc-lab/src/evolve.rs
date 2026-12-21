//! Evolutionary / genetic redstone circuit optimizer built on top of
//! [`mc_tick::batch::PopulationRunner`] and [`crate::CheckSet`].
//!
//! Automatically discovers tunable circuit timing/mode parameters (repeater
//! delays `1..=4`, and optionally comparator modes `compare`/`subtract`) from
//! any [`Simulation`] without prior circuit knowledge, then searches across CPU
//! cores using zero-allocation checkpoint restoration to:
//!
//! - repair mistimed / broken circuits so every [`crate::Check`] passes, and
//! - minimize settle latency (ticks) and unnecessary edits once passing.

use std::collections::HashMap;
use std::time::Instant;

use mc_tick::batch::PopulationRunner;
use mc_tick::{intern_companions, register_all_at, Bounds, Pos, Simulation, StateId, StopReason};
use serde::{Deserialize, Serialize};

use crate::check::{Baseline, CheckSet};
use crate::scenario::{execute_scenario, RunSummary, Scenario};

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

/// Parallel elitist genetic algorithm engine powered by [`PopulationRunner`].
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
    /// (called once per worker thread per generation, then checkpoint-reused
    /// across all candidates in that generation).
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

        let runner = if self.config.threads == 0 {
            PopulationRunner::new()
        } else {
            PopulationRunner::with_threads(self.config.threads)
        };

        let mut cache: HashMap<Genome, CandidateScore> = HashMap::new();
        let mut total_evals = 0usize;
        let mut total_ticks = 0u64;

        let eval_batch = |batch: &[Genome],
                          cache: &mut HashMap<Genome, CandidateScore>,
                          total_evals: &mut usize,
                          total_ticks: &mut u64| {
            let mut uncached: Vec<Genome> = Vec::new();
            for g in batch {
                if !cache.contains_key(g) && !uncached.contains(g) {
                    uncached.push(g.clone());
                }
            }
            if uncached.is_empty() {
                return 0usize;
            }

            let res = runner.eval_mutations_with(
                &uncached,
                || {
                    let (mut sim, _) = make_sim(base_origin);
                    sim.world_mut().set_live_wire_plans(true);
                    if self.config.fast_wire {
                        sim.set_fast_wire(true);
                    }
                    let _ = space.prepare_simulation(&mut sim, base_origin);
                    sim
                },
                |sim, genome| {
                    let resolved = space.prepare_simulation(sim, base_origin);
                    let mut passed = 0usize;
                    let mut ticks_sum = 0u64;
                    let mut bonus_sum = 0.0f64;
                    let mut last_reason = StopReason::Quiescent;
                    let pre_scenario_cp = if scenarios.len() > 1 {
                        Some(sim.checkpoint())
                    } else {
                        None
                    };

                    for (s_idx, scenario) in scenarios.iter().enumerate() {
                        if s_idx > 0 {
                            if let Some(ref cp) = pre_scenario_cp {
                                sim.restore(cp);
                            }
                        }
                        space.apply_resolved(sim, &resolved, genome);
                        if let Some(seed) = scenario.rng_seed {
                            sim.set_rng_seed(seed);
                        }
                        if scenario.warmup_ticks > 0 {
                            let _ = sim.run_until_quiescent(scenario.warmup_ticks);
                        }
                        let baseline = Baseline::capture(sim, bounds);
                        let summary = execute_scenario(sim, scenario);
                        last_reason = summary.stop_reason;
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
                        &self.config,
                    );
                    (
                        last_reason,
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
            );

            let count = uncached.len();
            *total_evals += count;
            *total_ticks += res.stats.total_ticks;
            for (genome, outcome) in uncached.into_iter().zip(res.outcomes) {
                cache.insert(genome, outcome.value);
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
}
