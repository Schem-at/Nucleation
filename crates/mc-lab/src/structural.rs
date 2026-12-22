//! Next-gen structural circuit evolution and NSGA-II multi-objective Pareto
//! frontier optimization on top of checkpoint-pooled [`mc_tick`] workers
//! (with optional SIMD / GPU fast pre-filtering for pure-parametric logic
//! variants).
//!
//! Unlike pure parametric tuning ([`crate::evolve`]), which only alters
//! repeater delays and comparator modes in place, [`StructuralEvolutionEngine`]
//! mutates **circuit topology** directly:
//!
//! - **Repeaters**: `{Delay(1..=4), BypassToWire, PruneToAir}` — replacing
//!   unnecessary repeaters with `minecraft:redstone_wire` on solid support saves
//!   2 game ticks of latency per stage and eliminates diode components;
//!   `PruneToAir` deletes dead repeaters.
//! - **Comparators**: `{Compare, Subtract, BypassToWire, PruneToAir}`.
//! - **Redstone wires** (configurable): `{KeepWire, BufferRepeater(facing, 1), PruneToAir}`
//!   — inserts signal-boosting repeaters into over-attenuated inline dust lines
//!   or prunes dead branches to air.
//!
//! Every candidate is scored across four simultaneous objectives
//! (`pass_rate`, `settle_ticks`, `active_blocks`, `delay_sum`) and selected
//! via NSGA-II non-dominated sorting + crowding distance so the search
//! maintains a diverse **Pareto frontier** (e.g., fastest circuit vs smallest
//! block-count circuit vs highest-reliability circuit).

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use mc_tick::{intern_companions, register_all_at, Bounds, Dir, Pos, Simulation, StateId};
use serde::{Deserialize, Serialize};

use crate::check::{Baseline, CheckSet};
use crate::evolve::{GeneKind, GeneSpace, Genome, PooledPopulationEvaluator, SimdEvalScenario};
use crate::scenario::{execute_scenario, Scenario};
use crate::simd_batch::{eval_genomes_simd_parallel, SimdCircuit};

/// Finite JSON-safe crowding distance assigned to boundary points on each
/// Pareto front (strictly larger than any interior 4-objective sum `<= 4.0`).
const CROWDING_BOUNDARY: f64 = 1e9;

/// Canonical empty wire descriptor passed to [`Simulation::place_block_by_hand`]
/// so vanilla shape derivation connects all valid neighboring faces cleanly.
const BASE_WIRE_DESC: &str =
    "minecraft:redstone_wire[east=none,north=none,power=0,south=none,west=none]";

/// Canonical air descriptor used when pruning a block to air.
const AIR_DESC: &str = "minecraft:air";

/// Horizontal cardinal facing for a buffered repeater inserted onto an inline
/// redstone wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructuralFacing {
    /// Facing north (`-z`; in Minecraft repeaters, reads north and outputs south).
    North,
    /// Facing south (`+z`; reads south and outputs north).
    South,
    /// Facing east (`+x`; reads east and outputs west).
    East,
    /// Facing west (`-x`; reads west and outputs east).
    West,
}

impl StructuralFacing {
    /// Lowercase Minecraft block-state property value (`"north"`, `"south"`, `"east"`, `"west"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::North => "north",
            Self::South => "south",
            Self::East => "east",
            Self::West => "west",
        }
    }
}

/// Topological or parametric allele available at a [`StructuralGene`] locus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum StructuralAllele {
    /// Keep/set a `minecraft:repeater` with delay in `1..=4` redstone ticks.
    Delay(u8),
    /// Keep/set a `minecraft:comparator` in `compare` mode.
    Compare,
    /// Keep/set a `minecraft:comparator` in `subtract` mode.
    Subtract,
    /// Keep an existing `minecraft:redstone_wire` unchanged.
    KeepWire,
    /// Replace a repeater or comparator with `minecraft:redstone_wire` on solid
    /// support to cut 2gt latency and eliminate diode components.
    BypassToWire,
    /// Replace an inline `minecraft:redstone_wire` with a signal-boosting
    /// `minecraft:repeater` of `(facing, delay)`.
    BufferRepeater(StructuralFacing, u8),
    /// Remove a redundant/dead repeater, comparator, or redstone wire to `minecraft:air`.
    PruneToAir,
}

/// Original block family at a discovered [`StructuralGene`] locus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructuralGeneKind {
    /// Originally a `minecraft:repeater`.
    Repeater,
    /// Originally a `minecraft:comparator`.
    Comparator,
    /// Originally a `minecraft:redstone_wire`.
    RedstoneWire,
}

/// One tunable topological locus discovered in a circuit [`Simulation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuralGene {
    /// Local `[x, y, z]` coordinates in the simulation world.
    pub pos: [i32; 3],
    /// Original block family at this locus.
    pub kind: StructuralGeneKind,
    /// Index into [`Self::alleles`] / [`Self::descriptors`] matching the untouched baseline.
    pub original: usize,
    /// Valid [`StructuralAllele`] choices at this locus.
    pub alleles: Vec<StructuralAllele>,
    /// Minecraft block-state descriptor corresponding to each allele.
    pub descriptors: Vec<String>,
}

/// Compact structural genome: one allele index per [`StructuralGene`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct StructuralGenome {
    /// Allele index (`0..gene.alleles.len()`) for each gene in [`StructuralGeneSpace`].
    pub alleles: Vec<u8>,
}

/// One concrete block edit between the baseline circuit and a mutated candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuralEdit {
    /// Local `[x, y, z]` coordinates of the modified block.
    pub pos: [i32; 3],
    /// Original block-state descriptor at `pos`.
    pub from: String,
    /// Mutated block-state descriptor at `pos`.
    pub to: String,
}

/// Configuration controlling [`StructuralGeneSpace::discover`] and
/// [`StructuralEvolutionEngine`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StructuralConfig {
    /// Candidate genomes per generation (default `48`).
    pub population: usize,
    /// Number of NSGA-II evolutionary generations (default `24`).
    pub generations: usize,
    /// Tournament size for NSGA-II crowded-comparison selection (default `2`).
    pub tournament_size: usize,
    /// Probability of uniform crossover between two selected parents (default `0.70`).
    pub crossover_rate: f64,
    /// Per-gene mutation rate (automatically floored to ~`1.5 / genes`; default `0.20`).
    pub mutation_rate: f64,
    /// Deterministic PRNG seed for reproducible structural searches.
    pub seed: u64,
    /// Worker thread count (`0` = all available hardware threads).
    pub threads: usize,
    /// Include `minecraft:comparator` loci in discovery (default `true`).
    pub include_comparators: bool,
    /// Include `minecraft:redstone_wire` loci in discovery (default `true`).
    pub include_wires: bool,
    /// Allow `BypassToWire` on repeaters/comparators resting on solid support (default `true`).
    pub allow_bypass_to_wire: bool,
    /// Allow `PruneToAir` on repeaters, comparators, and wires (default `true`).
    pub allow_prune_to_air: bool,
    /// Allow `BufferRepeater(facing, 1)` on inline redstone wires (default `true`).
    pub allow_buffer_repeaters: bool,
    /// Enable opt-in fast wire collapsing in pooled `mc-tick` workers (default `false`).
    pub fast_wire: bool,
    /// Enable GPU / 64-lane SIMD pre-filtering for pure-parametric variants when
    /// SIMD scenarios are provided (default `true`).
    pub use_simd_prefilter: bool,
}

impl Default for StructuralConfig {
    fn default() -> Self {
        Self {
            population: 48,
            generations: 24,
            tournament_size: 2,
            crossover_rate: 0.70,
            mutation_rate: 0.20,
            seed: 0x5354_5255_4354_4741,
            threads: 0,
            include_comparators: true,
            include_wires: true,
            allow_bypass_to_wire: true,
            allow_prune_to_air: true,
            allow_buffer_repeaters: true,
            fast_wire: false,
            use_simd_prefilter: true,
        }
    }
}

/// Complete topological search space discovered automatically from a [`Simulation`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StructuralGeneSpace {
    /// Ordered list of discovered structural genes (sorted by `(x, y, z)`).
    pub genes: Vec<StructuralGene>,
}

impl StructuralGeneSpace {
    /// Automatically discover all tunable repeaters, comparators, and redstone
    /// wires in `sim` according to `config`, sorted deterministically by `(x, y, z)`.
    pub fn discover(sim: &Simulation, config: &StructuralConfig) -> Self {
        let mut items: Vec<(Pos, String)> = sim
            .world()
            .iter_non_air()
            .filter_map(|(pos, sid)| {
                let desc = sim.registry().descriptor(sid)?;
                let is_rep = desc.starts_with("minecraft:repeater");
                let is_cmp = config.include_comparators && desc.starts_with("minecraft:comparator");
                let is_wire = config.include_wires && desc.starts_with("minecraft:redstone_wire");
                if is_rep || is_cmp || is_wire {
                    Some((pos, desc.to_string()))
                } else {
                    None
                }
            })
            .collect();
        items.sort_by_key(|(p, _)| (p.x, p.y, p.z));

        let mut genes = Vec::with_capacity(items.len());
        for (pos, desc) in items {
            if let Some(gene) = build_structural_gene(sim, pos, &desc, config) {
                genes.push(gene);
            }
        }
        Self { genes }
    }

    /// Number of discovered structural loci.
    pub fn len(&self) -> usize {
        self.genes.len()
    }

    /// Whether no structural loci were found.
    pub fn is_empty(&self) -> bool {
        self.genes.is_empty()
    }

    /// Construct the untouched baseline [`StructuralGenome`].
    pub fn baseline_genome(&self) -> StructuralGenome {
        StructuralGenome {
            alleles: self.genes.iter().map(|g| g.original as u8).collect(),
        }
    }

    /// Pre-intern every candidate block-state descriptor (including wire shapes
    /// and companion states) in `sim` and re-register behaviours once per worker.
    pub fn prepare_simulation(&self, sim: &mut Simulation, origin: [i32; 3]) -> Vec<Vec<StateId>> {
        let mut added_any = false;
        let mut resolved = Vec::with_capacity(self.genes.len());

        // Ensure canonical base wire is interned whenever any gene can place wire.
        let needs_wire = self.genes.iter().any(|g| {
            g.alleles
                .iter()
                .any(|a| matches!(a, StructuralAllele::BypassToWire | StructuralAllele::KeepWire))
        });
        if needs_wire && sim.registry().get(BASE_WIRE_DESC).is_none() && sim.registry_mut().intern(BASE_WIRE_DESC).is_ok() {
            added_any = true;
        }

        for gene in &self.genes {
            let mut ids = Vec::with_capacity(gene.descriptors.len());
            for desc in &gene.descriptors {
                if desc == AIR_DESC {
                    ids.push(StateId::AIR);
                } else if let Some(id) = sim.registry().get(desc) {
                    ids.push(id);
                } else if let Ok(id) = sim.registry_mut().intern(desc) {
                    added_any = true;
                    ids.push(id);
                } else {
                    ids.push(StateId::AIR);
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

    /// Apply `genome` cleanly onto a fresh/restored `sim`, preserving vanilla
    /// block-support and redstone-wire connection rules via
    /// [`Simulation::place_block_by_hand`] whenever topology changes.
    ///
    /// Returns the exact list of [`StructuralEdit`]s applied to `sim`.
    pub fn apply_to_simulation(
        &self,
        sim: &mut Simulation,
        resolved: &[Vec<StateId>],
        genome: &StructuralGenome,
    ) -> Vec<StructuralEdit> {
        let mut changed_indices: Vec<(usize, Pos, StateId, bool)> = Vec::new();
        for (idx, gene) in self.genes.iter().enumerate() {
            let allele_idx = usize::from(
                genome
                    .alleles
                    .get(idx)
                    .copied()
                    .unwrap_or(gene.original as u8),
            );
            if allele_idx == gene.original {
                continue;
            }
            let Some(&sid) = resolved.get(idx).and_then(|v| v.get(allele_idx)) else {
                continue;
            };
            let allele = gene
                .alleles
                .get(allele_idx)
                .copied()
                .unwrap_or(gene.alleles[gene.original]);
            let pos = Pos::new(gene.pos[0], gene.pos[1], gene.pos[2]);
            let topology_change = matches!(
                allele,
                StructuralAllele::BypassToWire
                    | StructuralAllele::BufferRepeater(_, _)
                    | StructuralAllele::PruneToAir
            );
            changed_indices.push((idx, pos, sid, topology_change));
        }

        if changed_indices.is_empty() {
            return Vec::new();
        }

        let any_topology = changed_indices.iter().any(|&(_, _, _, topo)| topo);

        // First apply non-topological (repeater delay / comparator mode) mutations
        // directly, then run vanilla placement/shape derivation for topological edits
        // (prune/bypass/buffer) so adjacent redstone wires connect/disconnect cleanly.
        for &(_, pos, sid, topo) in &changed_indices {
            if !topo {
                sim.world_mut().set(pos, sid);
            }
        }
        if any_topology {
            // Prune air first, then place repeaters, then place wires so wire
            // shapes derive cleanly against the final neighbors.
            for &(_, pos, sid, topo) in &changed_indices {
                if topo && sid == StateId::AIR {
                    sim.place_block_by_hand(pos, StateId::AIR);
                }
            }
            for &(idx, pos, sid, topo) in &changed_indices {
                if topo && sid != StateId::AIR {
                    let allele_idx = usize::from(genome.alleles[idx]);
                    if matches!(
                        self.genes[idx].alleles.get(allele_idx),
                        Some(StructuralAllele::BufferRepeater(_, _))
                    ) {
                        sim.place_block_by_hand(pos, sid);
                    }
                }
            }
            for &(idx, pos, sid, topo) in &changed_indices {
                if topo && sid != StateId::AIR {
                    let allele_idx = usize::from(genome.alleles[idx]);
                    if matches!(
                        self.genes[idx].alleles.get(allele_idx),
                        Some(StructuralAllele::BypassToWire)
                    ) {
                        sim.place_block_by_hand(pos, sid);
                    }
                }
            }
        }

        // Emit exact settled descriptors after vanilla placement rules ran.
        changed_indices
            .into_iter()
            .map(|(idx, pos, _, _)| {
                let gene = &self.genes[idx];
                let from = gene.descriptors[gene.original].clone();
                let actual_sid = sim.world().get(pos);
                let to = if actual_sid == StateId::AIR {
                    AIR_DESC.to_string()
                } else {
                    sim.registry()
                        .descriptor(actual_sid)
                        .unwrap_or(AIR_DESC)
                        .to_string()
                };
                StructuralEdit {
                    pos: gene.pos,
                    from,
                    to,
                }
            })
            .collect()
    }

    /// Compute symbolic [`StructuralEdit`]s between the baseline and `genome`
    /// without running a simulation.
    pub fn diff(&self, genome: &StructuralGenome) -> Vec<StructuralEdit> {
        let mut edits = Vec::new();
        for (idx, gene) in self.genes.iter().enumerate() {
            let allele_idx = usize::from(
                genome
                    .alleles
                    .get(idx)
                    .copied()
                    .unwrap_or(gene.original as u8),
            );
            if allele_idx != gene.original {
                if let (Some(from), Some(to)) = (
                    gene.descriptors.get(gene.original),
                    gene.descriptors.get(allele_idx),
                ) {
                    edits.push(StructuralEdit {
                        pos: gene.pos,
                        from: from.clone(),
                        to: to.clone(),
                    });
                }
            }
        }
        edits
    }

    /// Returns `true` iff every gene in `genome` preserves the baseline block
    /// topology (only tuning repeater delays or comparator modes in place).
    pub fn is_pure_parametric(&self, genome: &StructuralGenome) -> bool {
        for (idx, gene) in self.genes.iter().enumerate() {
            let allele_idx = usize::from(
                genome
                    .alleles
                    .get(idx)
                    .copied()
                    .unwrap_or(gene.original as u8),
            );
            let Some(allele) = gene.alleles.get(allele_idx) else {
                return false;
            };
            let ok = match gene.kind {
                StructuralGeneKind::Repeater => matches!(allele, StructuralAllele::Delay(_)),
                StructuralGeneKind::Comparator => {
                    matches!(allele, StructuralAllele::Compare | StructuralAllele::Subtract)
                }
                StructuralGeneKind::RedstoneWire => matches!(allele, StructuralAllele::KeepWire),
            };
            if !ok {
                return false;
            }
        }
        true
    }

    /// Sum of repeater delays (`1..=4`) across all active repeaters in `genome`
    /// (`BypassToWire` and `PruneToAir` contribute `0`; `BufferRepeater(_, d)` contributes `d`).
    pub fn delay_sum(&self, genome: &StructuralGenome) -> u32 {
        self.genes
            .iter()
            .enumerate()
            .map(|(idx, gene)| {
                let allele_idx = usize::from(
                    genome
                        .alleles
                        .get(idx)
                        .copied()
                        .unwrap_or(gene.original as u8),
                );
                match gene.alleles.get(allele_idx).copied() {
                    Some(StructuralAllele::Delay(d)) | Some(StructuralAllele::BufferRepeater(_, d)) => {
                        u32::from(d)
                    }
                    _ => 0,
                }
            })
            .sum()
    }

    /// Project a pure-parametric [`StructuralGenome`] onto a parametric
    /// [`GeneSpace`] for fast SIMD / GPU pre-filtering.
    fn project_to_parametric(
        &self,
        genome: &StructuralGenome,
        param_space: &GeneSpace,
    ) -> Option<Genome> {
        if !self.is_pure_parametric(genome) {
            return None;
        }
        let pos_map: HashMap<[i32; 3], StructuralAllele> = self
            .genes
            .iter()
            .enumerate()
            .filter_map(|(idx, g)| {
                let a_idx = usize::from(genome.alleles.get(idx).copied().unwrap_or(g.original as u8));
                Some((g.pos, *g.alleles.get(a_idx)?))
            })
            .collect();

        let mut alleles = Vec::with_capacity(param_space.genes.len());
        for pg in &param_space.genes {
            let a = match (pg.kind, pos_map.get(&pg.pos).copied()) {
                (GeneKind::RepeaterDelay, Some(StructuralAllele::Delay(d))) => d.clamp(1, 4) - 1,
                (GeneKind::ComparatorMode, Some(StructuralAllele::Compare)) => 0,
                (GeneKind::ComparatorMode, Some(StructuralAllele::Subtract)) => 1,
                _ => pg.original as u8,
            };
            alleles.push(a);
        }
        Some(Genome { alleles })
    }
}

/// Multi-objective score vector optimized by NSGA-II:
/// maximize `pass_rate`, minimize `settle_ticks`, minimize `active_blocks`,
/// and minimize `delay_sum`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ParetoObjective {
    /// Fraction of scenarios passing every check, in `[0.0, 1.0]` (**maximize**).
    pub pass_rate: f64,
    /// Total settle ticks simulated across all scenarios (**minimize**).
    pub settle_ticks: u64,
    /// Number of active redstone/logic component blocks remaining in the circuit (**minimize**).
    pub active_blocks: usize,
    /// Sum of repeater delays (`1..=4`) across all remaining repeaters (**minimize**).
    pub delay_sum: u32,
}

impl ParetoObjective {
    /// Returns `true` iff `self` Pareto-dominates `other`:
    /// no worse in all four objectives and strictly better in at least one.
    pub fn dominates(&self, other: &Self) -> bool {
        let no_worse = self.pass_rate >= other.pass_rate
            && self.settle_ticks <= other.settle_ticks
            && self.active_blocks <= other.active_blocks
            && self.delay_sum <= other.delay_sum;
        let strictly_better = self.pass_rate > other.pass_rate
            || self.settle_ticks < other.settle_ticks
            || self.active_blocks < other.active_blocks
            || self.delay_sum < other.delay_sum;
        no_worse && strictly_better
    }
}

/// One evaluated structural candidate on an NSGA-II Pareto front.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParetoCandidate {
    /// Structural genome alleles.
    pub genome: StructuralGenome,
    /// Four-dimensional multi-objective score.
    pub objectives: ParetoObjective,
    /// Number of scenarios that passed every check.
    pub passed_scenarios: usize,
    /// Total scenarios evaluated.
    pub total_scenarios: usize,
    /// Exact block-state edits from baseline to this candidate.
    pub edits: Vec<StructuralEdit>,
    /// NSGA-II non-dominated front rank (`0` = Pareto-optimal frontier).
    pub rank: usize,
    /// NSGA-II crowding distance within its front (higher = more diverse;
    /// boundary solutions receive `1e9`).
    pub crowding_distance: f64,
}

impl ParetoCandidate {
    /// Whether this candidate passed 100% of evaluated scenarios.
    pub fn all_passed(&self) -> bool {
        self.passed_scenarios == self.total_scenarios
    }
}

/// Extract the non-dominated Rank-0 Pareto frontier from `candidates`,
/// assigning NSGA-II crowding distances and deterministic ordering.
pub fn extract_pareto_frontier(candidates: &[ParetoCandidate]) -> Vec<ParetoCandidate> {
    if candidates.is_empty() {
        return Vec::new();
    }

    // Deduplicate identical genomes (preserving the first occurrence).
    let mut seen: HashSet<&[u8]> = HashSet::with_capacity(candidates.len());
    let unique: Vec<&ParetoCandidate> = candidates
        .iter()
        .filter(|c| seen.insert(c.genome.alleles.as_slice()))
        .collect();

    let mut frontier: Vec<ParetoCandidate> = Vec::new();
    for (i, ci) in unique.iter().enumerate() {
        let dominated = unique
            .iter()
            .enumerate()
            .any(|(j, cj)| i != j && cj.objectives.dominates(&ci.objectives));
        if !dominated {
            let mut copy = (*ci).clone();
            copy.rank = 0;
            frontier.push(copy);
        }
    }

    assign_crowding_distances(&mut frontier);
    frontier.sort_by(compare_pareto_display);
    frontier
}

/// Complete telemetry, Pareto frontier, and representative passing champions
/// produced by [`StructuralEvolutionEngine`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuralEvolutionReport {
    /// Number of structural loci discovered in the circuit.
    pub gene_count: usize,
    /// Number of NSGA-II generations executed.
    pub generations_run: usize,
    /// Total unique candidates evaluated across all generations.
    pub total_evaluations: usize,
    /// Number of pure-parametric evaluations accelerated via SIMD / GPU pre-filter.
    pub simd_prefiltered_evals: usize,
    /// Aggregate game ticks simulated across all workers and generations.
    pub total_ticks_simulated: u64,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: f64,
    /// Unique candidate evaluations per wall-clock second.
    pub evals_per_sec: f64,
    /// Evaluated untouched baseline circuit.
    pub baseline: ParetoCandidate,
    /// Non-dominated Rank-0 Pareto frontier across `(pass_rate, settle_ticks, active_blocks, delay_sum)`.
    pub pareto_frontier: Vec<ParetoCandidate>,
    /// Fastest 100%-passing candidate on the frontier (lowest `settle_ticks`,
    /// tie-broken by `active_blocks` then `delay_sum`).
    pub fastest_passing: Option<ParetoCandidate>,
    /// Smallest 100%-passing candidate on the frontier (lowest `active_blocks`,
    /// tie-broken by `settle_ticks` then `delay_sum`).
    pub smallest_passing: Option<ParetoCandidate>,
}

/// NSGA-II structural circuit evolution engine backed by checkpoint-pooled
/// parallel [`mc_tick`] workers and optional GPU/SIMD pre-filtering.
pub struct StructuralEvolutionEngine {
    config: StructuralConfig,
}

impl StructuralEvolutionEngine {
    /// Create a new structural evolution engine with `config`.
    pub fn new(config: StructuralConfig) -> Self {
        Self { config }
    }

    /// Evolve circuit topology and timing against `scenarios` and `checks`,
    /// returning the full multi-objective Pareto frontier.
    pub fn evolve<MakeSim>(
        &self,
        scenarios: &[Scenario],
        checks: &CheckSet,
        make_sim: MakeSim,
    ) -> StructuralEvolutionReport
    where
        MakeSim: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
    {
        self.evolve_inner(scenarios, checks, None, make_sim)
    }

    /// Evolve circuit topology and timing with an optional GPU / 64-lane SIMD
    /// fast pre-filter for pure-parametric pure-logic variants.
    ///
    /// Pure-parametric candidates that fail `simd_scenarios` on GPU/SIMD are
    /// scored immediately without touching `mc-tick`; all structurally mutated
    /// candidates and all SIMD-passing candidates are verified exactly on
    /// checkpoint-pooled `mc-tick` workers.
    pub fn evolve_with_simd_prefilter<MakeSim>(
        &self,
        scenarios: &[Scenario],
        checks: &CheckSet,
        simd_scenarios: &[SimdEvalScenario],
        input_positions: &[Pos],
        output_positions: &[Pos],
        make_sim: MakeSim,
    ) -> StructuralEvolutionReport
    where
        MakeSim: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
    {
        let prefilter = if self.config.use_simd_prefilter && !simd_scenarios.is_empty() {
            Some((simd_scenarios, input_positions, output_positions))
        } else {
            None
        };
        self.evolve_inner(scenarios, checks, prefilter, make_sim)
    }

    fn evolve_inner<MakeSim>(
        &self,
        scenarios: &[Scenario],
        checks: &CheckSet,
        simd_prefilter: Option<(&[SimdEvalScenario], &[Pos], &[Pos])>,
        make_sim: MakeSim,
    ) -> StructuralEvolutionReport
    where
        MakeSim: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
    {
        let t0 = Instant::now();
        let base_origin = scenarios.first().map(|s| s.origin).unwrap_or([0, 0, 0]);
        let (probe_sim, bounds) = make_sim(base_origin);
        let space = StructuralGeneSpace::discover(&probe_sim, &self.config);
        let baseline_genome = space.baseline_genome();
        let baseline_active_blocks = count_active_blocks(&probe_sim, bounds);

        // Optional SIMD / GPU pre-filter compilation for pure-parametric variants.
        let prefilter_ctx = simd_prefilter.and_then(|(s_scens, ins, outs)| {
            let circuit = SimdCircuit::compile(&probe_sim, ins, outs).ok()?;
            let param_space = GeneSpace::discover(&probe_sim, self.config.include_comparators);
            #[cfg(feature = "gpu")]
            let gpu = crate::gpu_batch::GpuSimdEvaluator::compile(&circuit).ok();
            Some(SimdPrefilter {
                circuit,
                param_space,
                scenarios: s_scens.to_vec(),
                baseline_active_blocks,
                threads: self.config.threads,
                #[cfg(feature = "gpu")]
                gpu,
            })
        });

        let pool = PooledPopulationEvaluator::new(self.config.threads);
        let fast_wire = self.config.fast_wire;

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
            |(sim, base_cp, resolved), genome: &StructuralGenome| {
                eval_structural_mc_tick(sim, base_cp, resolved, &space, bounds, scenarios, checks, genome)
            },
            |handle| {
                self.run_nsga2_loop(
                    &space,
                    baseline_genome,
                    t0,
                    prefilter_ctx.as_ref(),
                    |uncached| handle.eval_batch(uncached),
                )
            },
        )
    }

    fn run_nsga2_loop<EvalMcTick>(
        &self,
        space: &StructuralGeneSpace,
        baseline_genome: StructuralGenome,
        t0: Instant,
        prefilter: Option<&SimdPrefilter>,
        mut eval_mc_tick: EvalMcTick,
    ) -> StructuralEvolutionReport
    where
        EvalMcTick: FnMut(Vec<StructuralGenome>) -> Vec<(u64, ParetoCandidate)>,
    {
        let mut cache: HashMap<StructuralGenome, ParetoCandidate> = HashMap::new();
        let mut total_evals = 0usize;
        let mut simd_prefiltered_evals = 0usize;
        let mut total_ticks = 0u64;

        // Always evaluate the baseline circuit first on full mc-tick.
        {
            let outcomes = eval_mc_tick(vec![baseline_genome.clone()]);
            total_evals += 1;
            if let Some((ticks, cand)) = outcomes.into_iter().next() {
                total_ticks += ticks;
                cache.insert(cand.genome.clone(), cand);
            }
        }
        let baseline_cand = cache[&baseline_genome].clone();

        if space.is_empty() || self.config.generations == 0 {
            let frontier = extract_pareto_frontier(std::slice::from_ref(&baseline_cand));
            return build_report(
                space.len(),
                0,
                total_evals,
                simd_prefiltered_evals,
                total_ticks,
                t0,
                baseline_cand,
                frontier,
            );
        }

        let mut evaluate_batch = |batch: &[StructuralGenome],
                                  cache: &mut HashMap<StructuralGenome, ParetoCandidate>,
                                  total_evals: &mut usize,
                                  simd_prefiltered_evals: &mut usize,
                                  total_ticks: &mut u64| {
            let mut uncached: Vec<StructuralGenome> = Vec::new();
            let mut seen_batch: HashSet<&[u8]> = HashSet::new();
            for g in batch {
                if !cache.contains_key(g) && seen_batch.insert(g.alleles.as_slice()) {
                    uncached.push(g.clone());
                }
            }
            if uncached.is_empty() {
                return;
            }

            let mut need_mc_tick: Vec<StructuralGenome> = Vec::new();
            if let Some(pf) = prefilter {
                let mut pure_param: Vec<(StructuralGenome, Genome)> = Vec::new();
                for g in uncached {
                    if let Some(pg) = space.project_to_parametric(&g, &pf.param_space) {
                        pure_param.push((g, pg));
                    } else {
                        need_mc_tick.push(g);
                    }
                }
                if !pure_param.is_empty() {
                    let param_genomes: Vec<Genome> =
                        pure_param.iter().map(|(_, pg)| pg.clone()).collect();
                    let (pf_ticks, pf_scores) = pf.screen(&param_genomes);
                    *total_ticks += pf_ticks;
                    for ((sg, _), (passed, total_s, settle_t)) in
                        pure_param.into_iter().zip(pf_scores)
                    {
                        if passed < total_s {
                            // Fast-rejected by SIMD/GPU pre-filter!
                            let pass_rate = if total_s == 0 {
                                1.0
                            } else {
                                passed as f64 / total_s as f64
                            };
                            let delay_sum = space.delay_sum(&sg);
                            let edits = space.diff(&sg);
                            let cand = ParetoCandidate {
                                genome: sg.clone(),
                                objectives: ParetoObjective {
                                    pass_rate,
                                    settle_ticks: settle_t,
                                    active_blocks: pf.baseline_active_blocks,
                                    delay_sum,
                                },
                                passed_scenarios: passed,
                                total_scenarios: total_s,
                                edits,
                                rank: 0,
                                crowding_distance: 0.0,
                            };
                            cache.insert(sg, cand);
                            *total_evals += 1;
                            *simd_prefiltered_evals += 1;
                        } else {
                            // Passes SIMD/GPU -> confirm on full vanilla mc-tick!
                            need_mc_tick.push(sg);
                        }
                    }
                }
            } else {
                need_mc_tick = uncached;
            }

            if !need_mc_tick.is_empty() {
                let count = need_mc_tick.len();
                let outcomes = eval_mc_tick(need_mc_tick);
                *total_evals += count;
                for (ticks, cand) in outcomes {
                    *total_ticks += ticks;
                    cache.insert(cand.genome.clone(), cand);
                }
            }
        };

        let pop_size = self.config.population.max(8);
        let eff_mut_rate = self
            .config
            .mutation_rate
            .max(1.5 / (space.len() as f64))
            .min(0.8);
        let mut rng = SplitMix64::new(self.config.seed);

        let population = build_initial_population(space, &baseline_genome, pop_size, &mut rng);
        evaluate_batch(
            &population,
            &mut cache,
            &mut total_evals,
            &mut simd_prefiltered_evals,
            &mut total_ticks,
        );

        let mut ranked_pop = nsga2_select(&population, &cache, pop_size);
        let mut generations_run = 0usize;

        for gen in 0..self.config.generations {
            generations_run = gen + 1;

            // Breed offspring via NSGA-II crowded-comparison tournament selection.
            let mut offspring: Vec<StructuralGenome> = Vec::with_capacity(pop_size);
            while offspring.len() < pop_size {
                let p1 = nsga2_tournament(&ranked_pop, self.config.tournament_size, &mut rng);
                let mut child = if rng.next_f64() < self.config.crossover_rate {
                    let p2 = nsga2_tournament(&ranked_pop, self.config.tournament_size, &mut rng);
                    uniform_crossover(&p1.genome, &p2.genome, &mut rng)
                } else {
                    p1.genome.clone()
                };

                mutate_structural_genome(&mut child, space, eff_mut_rate, &mut rng);
                offspring.push(child);
            }

            evaluate_batch(
                &offspring,
                &mut cache,
                &mut total_evals,
                &mut simd_prefiltered_evals,
                &mut total_ticks,
            );

            // Elitist (mu + lambda) NSGA-II environmental selection over parents U offspring.
            let mut combined: Vec<StructuralGenome> =
                Vec::with_capacity(ranked_pop.len() + offspring.len());
            for c in &ranked_pop {
                combined.push(c.genome.clone());
            }
            combined.extend(offspring);
            ranked_pop = nsga2_select(&combined, &cache, pop_size);
        }

        // Extract global Pareto frontier across ALL evaluated unique candidates
        // so no non-dominated solution discovered in any generation is dropped.
        let all_evals: Vec<ParetoCandidate> = cache.into_values().collect();
        let frontier = extract_pareto_frontier(&all_evals);

        build_report(
            space.len(),
            generations_run,
            total_evals,
            simd_prefiltered_evals,
            total_ticks,
            t0,
            baseline_cand,
            frontier,
        )
    }
}

struct SimdPrefilter {
    circuit: SimdCircuit,
    param_space: GeneSpace,
    scenarios: Vec<SimdEvalScenario>,
    baseline_active_blocks: usize,
    threads: usize,
    #[cfg(feature = "gpu")]
    gpu: Option<crate::gpu_batch::GpuSimdEvaluator>,
}

impl SimdPrefilter {
    fn screen(&self, genomes: &[Genome]) -> (u64, Vec<(usize, usize, u64)>) {
        let total_s = self.scenarios.len();
        #[cfg(feature = "gpu")]
        if let Some(ref gpu) = self.gpu {
            if let Ok((ticks, gpu_scores)) =
                gpu.score_genomes_gpu(&self.param_space, genomes, &self.scenarios)
            {
                let out = gpu_scores
                    .into_iter()
                    .map(|s| (s.passed_scenarios, total_s, s.total_settle_ticks))
                    .collect();
                return (ticks, out);
            }
        }

        let prepared: Vec<(Vec<crate::evolve::SimdTimedInput>, u64, bool, &[crate::evolve::SimdOutputExpectation])> =
            self.scenarios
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

        let scores = eval_genomes_simd_parallel(
            &self.circuit,
            &self.param_space,
            genomes,
            self.threads,
            |circ, state, active| {
                let mut passed = [0usize; 64];
                let mut settle_sum = [0u64; 64];
                let mut ticks_sum = [0u64; 64];

                for (s_idx, (inputs, budget, require_settle, expected)) in
                    prepared.iter().enumerate()
                {
                    if s_idx > 0 {
                        state.reset_keep_mutations(circ);
                    }
                    let mut elapsed = 0u64;
                    let mut last_active = [0u64; 64];

                    for ev in inputs {
                        if ev.tick > elapsed {
                            for _ in 0..(ev.tick - elapsed) {
                                let act = state.step(circ);
                                elapsed += 1;
                                record_active_lanes(act, elapsed, &mut last_active);
                            }
                        }
                        state.set_input_mask(
                            circ,
                            ev.input_index,
                            if ev.powered { !0u64 } else { 0u64 },
                        );
                    }

                    let mut ok_mask = !0u64;
                    let settle_start = elapsed;
                    let mut settle_run = 0u64;
                    for _ in 0..*budget {
                        if state.is_all_quiescent() {
                            break;
                        }
                        let act = state.step(circ);
                        elapsed += 1;
                        settle_run += 1;
                        record_active_lanes(act, elapsed, &mut last_active);
                    }

                    let pending = state.pending_lanes();
                    if *require_settle {
                        ok_mask &= !pending;
                    }
                    for exp in *expected {
                        let actual = state.output_mask(circ, exp.output_index);
                        ok_mask &= if exp.expected_on { actual } else { !actual };
                    }

                    for lane in 0..active {
                        if ((ok_mask >> lane) & 1) != 0 {
                            passed[lane] += 1;
                        }
                        let lane_ticks = if ((pending >> lane) & 1) != 0 {
                            settle_start + *budget
                        } else if last_active[lane] > 0 {
                            last_active[lane]
                        } else {
                            settle_start + settle_run
                        };
                        settle_sum[lane] += lane_ticks;
                        ticks_sum[lane] += settle_start + settle_run;
                    }
                }

                (0..active)
                    .map(|lane| (ticks_sum[lane], passed[lane], total_s, settle_sum[lane]))
                    .collect()
            },
        );

        let mut total_ticks = 0u64;
        let mut out = Vec::with_capacity(scores.len());
        for (t, p, ts, st) in scores {
            total_ticks += t;
            out.push((p, ts, st));
        }
        (total_ticks, out)
    }
}

fn record_active_lanes(mut bits: u64, tick: u64, last_active: &mut [u64; 64]) {
    while bits != 0 {
        let lane = bits.trailing_zeros() as usize;
        last_active[lane] = tick;
        bits &= bits - 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_structural_mc_tick(
    sim: &mut Simulation,
    base_cp: &mc_tick::Checkpoint,
    resolved: &[Vec<StateId>],
    space: &StructuralGeneSpace,
    bounds: Bounds,
    scenarios: &[Scenario],
    checks: &CheckSet,
    genome: &StructuralGenome,
) -> (u64, ParetoCandidate) {
    let mut passed = 0usize;
    let mut ticks_sum = 0u64;
    let mut edits = Vec::new();
    let mut active_blocks = 0usize;

    if scenarios.is_empty() {
        sim.restore(base_cp);
        edits = space.apply_to_simulation(sim, resolved, genome);
        active_blocks = count_active_blocks(sim, bounds);
    } else {
        for (s_idx, scenario) in scenarios.iter().enumerate() {
            sim.restore(base_cp);
            let applied = space.apply_to_simulation(sim, resolved, genome);
            if s_idx == 0 {
                edits = applied;
                active_blocks = count_active_blocks(sim, bounds);
            }
            if let Some(seed) = scenario.rng_seed {
                sim.set_rng_seed(seed);
            }
            if scenario.warmup_ticks > 0 {
                let _ = sim.run_until_quiescent(scenario.warmup_ticks);
            }
            let baseline = Baseline::capture(sim, bounds);
            let summary = execute_scenario(sim, scenario);
            ticks_sum += summary.ticks_run;
            if checks.verify(sim, &baseline, &summary).is_ok() {
                passed += 1;
            }
        }
    }

    let total_scenarios = scenarios.len();
    let pass_rate = if total_scenarios == 0 {
        1.0
    } else {
        passed as f64 / total_scenarios as f64
    };
    let delay_sum = space.delay_sum(genome);

    (
        ticks_sum,
        ParetoCandidate {
            genome: genome.clone(),
            objectives: ParetoObjective {
                pass_rate,
                settle_ticks: ticks_sum,
                active_blocks,
                delay_sum,
            },
            passed_scenarios: passed,
            total_scenarios,
            edits,
            rank: 0,
            crowding_distance: 0.0,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn build_report(
    gene_count: usize,
    generations_run: usize,
    total_evaluations: usize,
    simd_prefiltered_evals: usize,
    total_ticks_simulated: u64,
    t0: Instant,
    baseline: ParetoCandidate,
    pareto_frontier: Vec<ParetoCandidate>,
) -> StructuralEvolutionReport {
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let secs = (elapsed_ms / 1000.0).max(1e-9);

    let fastest_passing = pareto_frontier
        .iter()
        .filter(|c| c.all_passed())
        .min_by(|a, b| {
            a.objectives
                .settle_ticks
                .cmp(&b.objectives.settle_ticks)
                .then_with(|| a.objectives.active_blocks.cmp(&b.objectives.active_blocks))
                .then_with(|| a.objectives.delay_sum.cmp(&b.objectives.delay_sum))
        })
        .cloned();

    let smallest_passing = pareto_frontier
        .iter()
        .filter(|c| c.all_passed())
        .min_by(|a, b| {
            a.objectives
                .active_blocks
                .cmp(&b.objectives.active_blocks)
                .then_with(|| a.objectives.settle_ticks.cmp(&b.objectives.settle_ticks))
                .then_with(|| a.objectives.delay_sum.cmp(&b.objectives.delay_sum))
        })
        .cloned();

    StructuralEvolutionReport {
        gene_count,
        generations_run,
        total_evaluations,
        simd_prefiltered_evals,
        total_ticks_simulated,
        elapsed_ms,
        evals_per_sec: total_evaluations as f64 / secs,
        baseline,
        pareto_frontier,
        fastest_passing,
        smallest_passing,
    }
}

/// Count active redstone/logic components inside `bounds` (excluding air and
/// passive solid building blocks such as stone, wool, or glass).
pub fn count_active_blocks(sim: &Simulation, bounds: Bounds) -> usize {
    sim.world()
        .iter_non_air()
        .filter(|&(pos, sid)| {
            bounds.contains(pos)
                && sim
                    .registry()
                    .descriptor(sid)
                    .map(is_active_redstone_block)
                    .unwrap_or(false)
        })
        .count()
}

fn is_active_redstone_block(desc: &str) -> bool {
    let name = desc.split('[').next().unwrap_or(desc);
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(
        short,
        "redstone_wire"
            | "repeater"
            | "comparator"
            | "redstone_torch"
            | "redstone_wall_torch"
            | "redstone_lamp"
            | "redstone_block"
            | "lever"
            | "piston"
            | "sticky_piston"
            | "observer"
            | "dropper"
            | "dispenser"
            | "hopper"
            | "crafter"
            | "target"
            | "note_block"
            | "daylight_detector"
            | "sculk_sensor"
            | "calibrated_sculk_sensor"
            | "tripwire_hook"
            | "tripwire"
            | "tnt"
            | "copper_bulb"
            | "exposed_copper_bulb"
            | "weathered_copper_bulb"
            | "oxidized_copper_bulb"
            | "waxed_copper_bulb"
            | "waxed_exposed_copper_bulb"
            | "waxed_weathered_copper_bulb"
            | "waxed_oxidized_copper_bulb"
    ) || short.ends_with("_button")
        || short.ends_with("_pressure_plate")
        || short.ends_with("_rail")
}

fn has_solid_support(sim: &Simulation, pos: Pos) -> bool {
    let below = pos.offset(Dir::Down);
    if !sim.world().bounds().contains(below) {
        return false;
    }
    let sid = sim.world().get(below);
    if sid == StateId::AIR {
        return false;
    }
    let Some(desc) = sim.registry().descriptor(sid) else {
        return false;
    };
    let name = desc.split('[').next().unwrap_or(desc);
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    !matches!(
        short,
        "air"
            | "cave_air"
            | "void_air"
            | "water"
            | "lava"
            | "redstone_wire"
            | "repeater"
            | "comparator"
            | "redstone_torch"
            | "redstone_wall_torch"
            | "lever"
    )
}

fn parse_props(desc: &str) -> (&str, Vec<(String, String)>) {
    let (name, props_raw) = match desc.split_once('[') {
        Some((n, rest)) => (n, rest.strip_suffix(']').unwrap_or(rest)),
        None => (desc, ""),
    };
    let props = props_raw
        .split(',')
        .filter_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            Some((k.trim().to_string(), v.trim().to_string()))
        })
        .collect();
    (name, props)
}

fn rebuild_desc(name: &str, base: &[(String, String)], overrides: &[(&str, &str)]) -> String {
    let mut map: Vec<(String, String)> = base.to_vec();
    for &(key, val) in overrides {
        if let Some(entry) = map.iter_mut().find(|(k, _)| k == key) {
            entry.1 = val.to_string();
        } else {
            map.push((key.to_string(), val.to_string()));
        }
    }
    map.sort_by(|a, b| a.0.cmp(&b.0));
    let body: Vec<String> = map.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{name}[{}]", body.join(","))
}

fn build_structural_gene(
    sim: &Simulation,
    pos: Pos,
    desc: &str,
    config: &StructuralConfig,
) -> Option<StructuralGene> {
    let (name, props) = parse_props(desc);
    let supported = has_solid_support(sim, pos);

    if name == "minecraft:repeater" {
        let cur_delay: u8 = props
            .iter()
            .find(|(k, _)| k == "delay")
            .and_then(|(_, v)| v.parse::<u8>().ok())
            .unwrap_or(1)
            .clamp(1, 4);
        let mut alleles = Vec::with_capacity(6);
        let mut descriptors = Vec::with_capacity(6);
        for d in 1u8..=4 {
            let d_str = d.to_string();
            alleles.push(StructuralAllele::Delay(d));
            descriptors.push(rebuild_desc(
                name,
                &props,
                &[("delay", &d_str), ("locked", "false"), ("powered", "false")],
            ));
        }
        if config.allow_bypass_to_wire && supported {
            alleles.push(StructuralAllele::BypassToWire);
            descriptors.push(BASE_WIRE_DESC.to_string());
        }
        if config.allow_prune_to_air {
            alleles.push(StructuralAllele::PruneToAir);
            descriptors.push(AIR_DESC.to_string());
        }
        return Some(StructuralGene {
            pos: [pos.x, pos.y, pos.z],
            kind: StructuralGeneKind::Repeater,
            original: usize::from(cur_delay - 1),
            alleles,
            descriptors,
        });
    }

    if name == "minecraft:comparator" {
        let cur_mode = props
            .iter()
            .find(|(k, _)| k == "mode")
            .map(|(_, v)| v.as_str())
            .unwrap_or("compare");
        let original = usize::from(cur_mode == "subtract");
        let mut alleles = vec![StructuralAllele::Compare, StructuralAllele::Subtract];
        let mut descriptors = vec![
            rebuild_desc(name, &props, &[("mode", "compare"), ("powered", "false")]),
            rebuild_desc(name, &props, &[("mode", "subtract"), ("powered", "false")]),
        ];
        if config.allow_bypass_to_wire && supported {
            alleles.push(StructuralAllele::BypassToWire);
            descriptors.push(BASE_WIRE_DESC.to_string());
        }
        if config.allow_prune_to_air {
            alleles.push(StructuralAllele::PruneToAir);
            descriptors.push(AIR_DESC.to_string());
        }
        return Some(StructuralGene {
            pos: [pos.x, pos.y, pos.z],
            kind: StructuralGeneKind::Comparator,
            original,
            alleles,
            descriptors,
        });
    }

    if name == "minecraft:redstone_wire" {
        let mut alleles = vec![StructuralAllele::KeepWire];
        let mut descriptors = vec![desc.to_string()];

        if config.allow_buffer_repeaters && supported {
            for facing in infer_inline_wire_facings(sim, pos, &props) {
                alleles.push(StructuralAllele::BufferRepeater(facing, 1));
                descriptors.push(format!(
                    "minecraft:repeater[delay=1,facing={},locked=false,powered=false]",
                    facing.as_str()
                ));
            }
        }
        if config.allow_prune_to_air {
            alleles.push(StructuralAllele::PruneToAir);
            descriptors.push(AIR_DESC.to_string());
        }

        if alleles.len() <= 1 {
            return None;
        }
        return Some(StructuralGene {
            pos: [pos.x, pos.y, pos.z],
            kind: StructuralGeneKind::RedstoneWire,
            original: 0,
            alleles,
            descriptors,
        });
    }

    None
}

/// Infer candidate repeater facings for an inline redstone wire.
/// Returns `[West, East]` for an E-W inline wire, `[North, South]` for an N-S
/// inline wire, and empty for corners/T-junctions where a straight repeater
/// would sever perpendicular branches.
fn infer_inline_wire_facings(
    sim: &Simulation,
    pos: Pos,
    props: &[(String, String)],
) -> Vec<StructuralFacing> {
    let conn = |key: &str| {
        props
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v != "none")
            .unwrap_or(false)
    };
    let mut has_ew = conn("east") || conn("west");
    let mut has_ns = conn("north") || conn("south");

    // If wire properties were authored as all `none`, inspect adjacent active blocks.
    if !has_ew && !has_ns {
        let is_redstone_neighbor = |dir: Dir| -> bool {
            let np = pos.offset(dir);
            if !sim.world().bounds().contains(np) {
                return false;
            }
            let sid = sim.world().get(np);
            sid != StateId::AIR
                && sim
                    .registry()
                    .descriptor(sid)
                    .map(is_active_redstone_block)
                    .unwrap_or(false)
        };
        has_ew = is_redstone_neighbor(Dir::East) || is_redstone_neighbor(Dir::West);
        has_ns = is_redstone_neighbor(Dir::North) || is_redstone_neighbor(Dir::South);
    }

    match (has_ew, has_ns) {
        (true, false) => vec![StructuralFacing::West, StructuralFacing::East],
        (false, true) => vec![StructuralFacing::North, StructuralFacing::South],
        _ => Vec::new(),
    }
}

/// NSGA-II non-dominated sorting + crowding distance truncation to `target_size`.
fn nsga2_select(
    genomes: &[StructuralGenome],
    cache: &HashMap<StructuralGenome, ParetoCandidate>,
    target_size: usize,
) -> Vec<ParetoCandidate> {
    let mut seen: HashSet<&[u8]> = HashSet::with_capacity(genomes.len());
    let mut pool: Vec<ParetoCandidate> = Vec::with_capacity(genomes.len());
    for g in genomes {
        if seen.insert(g.alleles.as_slice()) {
            if let Some(cand) = cache.get(g) {
                pool.push(cand.clone());
            }
        }
    }
    if pool.is_empty() {
        return Vec::new();
    }

    let fronts = fast_non_dominated_sort(&pool);
    let mut selected = Vec::with_capacity(target_size.min(pool.len()));

    for (rank, front_indices) in fronts.into_iter().enumerate() {
        let mut front: Vec<ParetoCandidate> = front_indices
            .into_iter()
            .map(|idx| {
                let mut c = pool[idx].clone();
                c.rank = rank;
                c
            })
            .collect();
        assign_crowding_distances(&mut front);

        if selected.len() + front.len() <= target_size {
            selected.extend(front);
        } else {
            // Sort by crowding distance descending to preserve maximum frontier diversity.
            front.sort_by(|a, b| {
                b.crowding_distance
                    .total_cmp(&a.crowding_distance)
                    .then_with(|| compare_pareto_display(a, b))
            });
            let remaining = target_size.saturating_sub(selected.len());
            selected.extend(front.into_iter().take(remaining));
            break;
        }
    }

    selected
}

/// Fast non-dominated sorting (Deb et al. 2002 NSGA-II), partitioning indices
/// into Pareto fronts `F_0, F_1, ...`.
fn fast_non_dominated_sort(pool: &[ParetoCandidate]) -> Vec<Vec<usize>> {
    let n = pool.len();
    let mut dominates_list: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dom_count: Vec<usize> = vec![0; n];
    let mut fronts: Vec<Vec<usize>> = Vec::new();
    let mut first_front: Vec<usize> = Vec::new();

    for (p, cp) in pool.iter().enumerate() {
        for (q, cq) in pool.iter().enumerate() {
            if p == q {
                continue;
            }
            if cp.objectives.dominates(&cq.objectives) {
                dominates_list[p].push(q);
            } else if cq.objectives.dominates(&cp.objectives) {
                dom_count[p] += 1;
            }
        }
        if dom_count[p] == 0 {
            first_front.push(p);
        }
    }

    if first_front.is_empty() {
        return fronts;
    }
    fronts.push(first_front);

    let mut f_idx = 0usize;
    while f_idx < fronts.len() {
        let mut next_front = Vec::new();
        for &p in &fronts[f_idx] {
            for &q in &dominates_list[p] {
                dom_count[q] = dom_count[q].saturating_sub(1);
                if dom_count[q] == 0 {
                    next_front.push(q);
                }
            }
        }
        if !next_front.is_empty() {
            fronts.push(next_front);
        }
        f_idx += 1;
    }

    fronts
}

/// Compute NSGA-II crowding distances in-place across the four normalized objectives.
fn assign_crowding_distances(front: &mut [ParetoCandidate]) {
    let m = front.len();
    if m == 0 {
        return;
    }
    for c in front.iter_mut() {
        c.crowding_distance = 0.0;
    }
    if m <= 2 {
        for c in front.iter_mut() {
            c.crowding_distance = CROWDING_BOUNDARY;
        }
        return;
    }

    let extractors: [fn(&ParetoObjective) -> f64; 4] = [
        |o| o.pass_rate,
        |o| o.settle_ticks as f64,
        |o| o.active_blocks as f64,
        |o| f64::from(o.delay_sum),
    ];

    let mut order: Vec<usize> = (0..m).collect();
    for extract in extractors {
        order.sort_by(|&a, &b| {
            extract(&front[a].objectives).total_cmp(&extract(&front[b].objectives))
        });
        let min_v = extract(&front[order[0]].objectives);
        let max_v = extract(&front[order[m - 1]].objectives);
        front[order[0]].crowding_distance = CROWDING_BOUNDARY;
        front[order[m - 1]].crowding_distance = CROWDING_BOUNDARY;
        let span = max_v - min_v;
        if span <= 0.0 {
            continue;
        }
        for w in order.windows(3) {
            let prev_v = extract(&front[w[0]].objectives);
            let cur_idx = w[1];
            let next_v = extract(&front[w[2]].objectives);
            if front[cur_idx].crowding_distance < CROWDING_BOUNDARY {
                front[cur_idx].crowding_distance += (next_v - prev_v) / span;
            }
        }
    }
}

fn compare_pareto_display(a: &ParetoCandidate, b: &ParetoCandidate) -> std::cmp::Ordering {
    b.objectives
        .pass_rate
        .total_cmp(&a.objectives.pass_rate)
        .then_with(|| a.objectives.settle_ticks.cmp(&b.objectives.settle_ticks))
        .then_with(|| a.objectives.active_blocks.cmp(&b.objectives.active_blocks))
        .then_with(|| a.objectives.delay_sum.cmp(&b.objectives.delay_sum))
        .then_with(|| a.genome.alleles.cmp(&b.genome.alleles))
}

fn nsga2_tournament<'a>(
    pop: &'a [ParetoCandidate],
    k: usize,
    rng: &mut SplitMix64,
) -> &'a ParetoCandidate {
    let k = k.max(1).min(pop.len());
    let mut best = &pop[rng.next_usize(pop.len())];
    for _ in 1..k {
        let cand = &pop[rng.next_usize(pop.len())];
        let better = cand.rank < best.rank
            || (cand.rank == best.rank && cand.crowding_distance > best.crowding_distance);
        if better {
            best = cand;
        }
    }
    best
}

fn uniform_crossover(
    a: &StructuralGenome,
    b: &StructuralGenome,
    rng: &mut SplitMix64,
) -> StructuralGenome {
    let alleles = a
        .alleles
        .iter()
        .zip(b.alleles.iter())
        .map(|(&ga, &gb)| if rng.next_u64() & 1 == 0 { ga } else { gb })
        .collect();
    StructuralGenome { alleles }
}

fn build_initial_population(
    space: &StructuralGeneSpace,
    baseline: &StructuralGenome,
    pop_size: usize,
    rng: &mut SplitMix64,
) -> Vec<StructuralGenome> {
    let mut pop = Vec::with_capacity(pop_size);
    pop.push(baseline.clone());

    // Heuristic 1: tighten all repeaters to Delay(1).
    let all_min_delay = StructuralGenome {
        alleles: space
            .genes
            .iter()
            .map(|g| {
                g.alleles
                    .iter()
                    .position(|a| matches!(a, StructuralAllele::Delay(1)))
                    .unwrap_or(g.original) as u8
            })
            .collect(),
    };
    if all_min_delay != *baseline && pop.len() < pop_size {
        pop.push(all_min_delay);
    }

    // Heuristic 2: bypass all eligible repeaters to wire.
    let all_bypass = StructuralGenome {
        alleles: space
            .genes
            .iter()
            .map(|g| {
                if g.kind == StructuralGeneKind::Repeater {
                    g.alleles
                        .iter()
                        .position(|a| matches!(a, StructuralAllele::BypassToWire))
                        .unwrap_or(g.original) as u8
                } else {
                    g.original as u8
                }
            })
            .collect(),
    };
    if all_bypass != *baseline && pop.len() < pop_size {
        pop.push(all_bypass);
    }

    // Heuristic 3: single-locus structural probes (prune / bypass / buffer).
    for (idx, gene) in space.genes.iter().enumerate() {
        if pop.len() >= pop_size / 2 {
            break;
        }
        if let Some(prune_idx) = gene
            .alleles
            .iter()
            .position(|a| matches!(a, StructuralAllele::PruneToAir))
        {
            let mut probe = baseline.clone();
            probe.alleles[idx] = prune_idx as u8;
            if probe != *baseline {
                pop.push(probe);
            }
        }
    }

    // Fill remainder with randomized structural mutations.
    while pop.len() < pop_size {
        let mut g = baseline.clone();
        let k_muts = 1 + rng.next_usize(space.len().clamp(1, 4));
        for _ in 0..k_muts {
            let idx = rng.next_usize(space.len());
            mutate_single_locus(&mut g, idx, &space.genes[idx], rng);
        }
        pop.push(g);
    }
    pop
}

fn mutate_structural_genome(
    genome: &mut StructuralGenome,
    space: &StructuralGeneSpace,
    eff_mut_rate: f64,
    rng: &mut SplitMix64,
) {
    let mut mutated = false;
    for (idx, gene) in space.genes.iter().enumerate() {
        if rng.next_f64() < eff_mut_rate {
            mutate_single_locus(genome, idx, gene, rng);
            mutated = true;
        }
    }
    if !mutated && !space.is_empty() {
        let idx = rng.next_usize(space.len());
        mutate_single_locus(genome, idx, &space.genes[idx], rng);
    }
}

fn mutate_single_locus(
    genome: &mut StructuralGenome,
    idx: usize,
    gene: &StructuralGene,
    rng: &mut SplitMix64,
) {
    let n = gene.alleles.len();
    if n <= 1 {
        return;
    }
    let cur = usize::from(genome.alleles[idx]);
    let mut pick = rng.next_usize(n - 1);
    if pick >= cur {
        pick += 1;
    }
    genome.alleles[idx] = pick as u8;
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

    /// Build an over-buffered 4-repeater chain (`delay=1` on every repeater ->
    /// 8 game ticks latency!) resting on solid stone between a lever and a lamp.
    /// Structural GA should discover `BypassToWire` on the repeaters, cutting
    /// latency strictly below the delay=1 repeater chain while maintaining exact
    /// ON and OFF output parity!
    fn make_overbuffered_repeater_chain(origin: [i32; 3]) -> (Simulation, Bounds) {
        let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(7, 2, 2));
        let mut sim = Simulation::new(bounds);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep1 = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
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
            sim.world_mut().set(Pos::new(x, 1, 1), rep1);
        }
        sim.world_mut().set(Pos::new(6, 1, 1), lamp);
        sim.discard_recording();
        (sim, bounds)
    }

    /// Build a working lever -> wire -> repeater -> lamp circuit WITH a dead
    /// unused 4-block redstone branch off the side (wire + repeater + wire + wire).
    fn make_circuit_with_dead_branch(origin: [i32; 3]) -> (Simulation, Bounds) {
        let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(6, 2, 6));
        let mut sim = Simulation::new(bounds);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let wire_base = sim.registry_mut().intern(BASE_WIRE_DESC).unwrap();
        let rep_main = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let rep_dead = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=2,facing=north,locked=false,powered=false]")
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

        for x in 1..=5 {
            for z in 1..=5 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        // Main path along z=1: lever(1,1,1) -> wire(2,1,1) -> rep(3,1,1) -> lamp(4,1,1)
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        sim.world_mut().set(Pos::new(3, 1, 1), rep_main);
        sim.world_mut().set(Pos::new(4, 1, 1), lamp);
        sim.place_block_by_hand(Pos::new(2, 1, 1), wire_base);

        // Dead unused side branch along x=2, z=2..=5: wire -> repeater -> wire -> wire
        sim.place_block_by_hand(Pos::new(2, 1, 2), wire_base);
        sim.place_block_by_hand(Pos::new(2, 1, 3), rep_dead);
        sim.place_block_by_hand(Pos::new(2, 1, 4), wire_base);
        sim.place_block_by_hand(Pos::new(2, 1, 5), wire_base);

        sim.discard_recording();
        (sim, bounds)
    }

    /// Build an over-attenuated 17-block wire line (lever at x=1, 16 wires at
    /// x=2..=17, lamp at x=18). Redstone dust dies at x=17 (power=0), so the
    /// baseline FAILS until structural GA inserts a `BufferRepeater`!
    fn make_over_attenuated_wire_line(origin: [i32; 3]) -> (Simulation, Bounds) {
        let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(19, 2, 2));
        let mut sim = Simulation::new(bounds);
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let wire_base = sim.registry_mut().intern(BASE_WIRE_DESC).unwrap();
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
        for x in 1..=18 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        sim.world_mut().set(Pos::new(18, 1, 1), lamp);
        for x in 2..=17 {
            sim.place_block_by_hand(Pos::new(x, 1, 1), wire_base);
        }
        sim.discard_recording();
        (sim, bounds)
    }

    #[test]
    fn structural_ga_discovers_repeater_bypass_to_wire_cutting_latency_below_delay1_chain() {
        let scenario_on = Scenario {
            origin: [0, 0, 0],
            warmup_ticks: 0,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 1] },
            }],
            settle_ticks: 30,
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

        let engine = StructuralEvolutionEngine::new(StructuralConfig {
            population: 24,
            generations: 8,
            threads: 4,
            include_wires: false,
            ..StructuralConfig::default()
        });
        let report = engine.evolve(&[scenario_on], &checks, make_overbuffered_repeater_chain);

        assert_eq!(report.gene_count, 4);
        assert!(report.baseline.all_passed());
        // Baseline has 4 delay=1 repeaters -> 8 game ticks settle latency.
        assert_eq!(report.baseline.objectives.delay_sum, 4);
        assert!(
            report.baseline.objectives.settle_ticks >= 8,
            "expected delay=1 chain baseline >= 8gt, got {}",
            report.baseline.objectives.settle_ticks
        );

        let fastest = report
            .fastest_passing
            .as_ref()
            .expect("expected a passing solution on Pareto frontier");
        assert!(
            fastest.objectives.settle_ticks < report.baseline.objectives.settle_ticks,
            "expected BypassToWire to strictly beat delay=1 repeater chain latency: fastest={} vs baseline={}",
            fastest.objectives.settle_ticks,
            report.baseline.objectives.settle_ticks
        );
        assert_eq!(
            fastest.objectives.delay_sum, 0,
            "all 4 repeaters should be bypassed to wire"
        );
        assert!(
            fastest
                .edits
                .iter()
                .all(|e| e.to.starts_with("minecraft:redstone_wire")),
            "expected BypassToWire edits, got {:?}",
            fastest.edits
        );

        // Double-check exact output parity on a fresh Simulation (OFF before flip, ON after flip).
        let (mut sim, _) = make_overbuffered_repeater_chain([0, 0, 0]);
        let space = StructuralGeneSpace::discover(
            &sim,
            &StructuralConfig {
                include_wires: false,
                ..StructuralConfig::default()
            },
        );
        let resolved = space.prepare_simulation(&mut sim, [0, 0, 0]);
        space.apply_to_simulation(&mut sim, &resolved, &fastest.genome);
        let lamp_off = sim
            .registry()
            .descriptor(sim.world().get(Pos::new(6, 1, 1)))
            .unwrap();
        assert!(lamp_off.contains("lit=false"));
        sim.use_block(Pos::new(1, 1, 1));
        sim.run_until_quiescent(10);
        let lamp_on = sim
            .registry()
            .descriptor(sim.world().get(Pos::new(6, 1, 1)))
            .unwrap();
        assert!(lamp_on.contains("lit=true"));
    }

    #[test]
    fn structural_ga_prunes_dead_branches_to_minimize_active_blocks() {
        let scenario = Scenario {
            origin: [0, 0, 0],
            warmup_ticks: 0,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 1] },
            }],
            settle_ticks: 24,
            stop_on_quiescent: true,
            ..Scenario::default()
        };
        let lamp_lit = FnCheck::new("lamp_lit", |sim, _base, _sum| {
            let sid = sim.world().get(Pos::new(4, 1, 1));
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

        let engine = StructuralEvolutionEngine::new(StructuralConfig {
            population: 36,
            generations: 16,
            threads: 4,
            include_wires: true,
            allow_prune_to_air: true,
            allow_bypass_to_wire: true,
            allow_buffer_repeaters: false,
            ..StructuralConfig::default()
        });
        let report = engine.evolve(&[scenario], &checks, make_circuit_with_dead_branch);

        assert!(report.baseline.all_passed());
        // Baseline active blocks: lever + wire + rep + lamp (4 main) + 4 dead branch = 8
        assert_eq!(report.baseline.objectives.active_blocks, 8);

        let smallest = report
            .smallest_passing
            .as_ref()
            .expect("expected a passing pruned candidate");
        assert!(
            smallest.objectives.active_blocks < report.baseline.objectives.active_blocks,
            "expected pruned active_blocks < baseline (8), got {}",
            smallest.objectives.active_blocks
        );
        // Should prune all 4 dead branch blocks down to 4 active blocks!
        assert_eq!(
            smallest.objectives.active_blocks, 4,
            "expected all 4 dead branch blocks pruned; edits={:?}",
            smallest.edits
        );
        let pruned_to_air = smallest
            .edits
            .iter()
            .filter(|e| e.to == AIR_DESC)
            .count();
        assert_eq!(pruned_to_air, 4);
    }

    #[test]
    fn structural_ga_inserts_buffer_repeater_to_repair_over_attenuated_wire_line() {
        let scenario = Scenario {
            origin: [0, 0, 0],
            warmup_ticks: 0,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 1] },
            }],
            settle_ticks: 24,
            stop_on_quiescent: true,
            ..Scenario::default()
        };
        let lamp_lit = FnCheck::new("lamp_lit", |sim, _base, _sum| {
            let sid = sim.world().get(Pos::new(18, 1, 1));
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

        let engine = StructuralEvolutionEngine::new(StructuralConfig {
            population: 48,
            generations: 16,
            threads: 4,
            include_wires: true,
            allow_buffer_repeaters: true,
            allow_prune_to_air: false,
            ..StructuralConfig::default()
        });
        let report = engine.evolve(&[scenario], &checks, make_over_attenuated_wire_line);

        assert!(
            !report.baseline.all_passed(),
            "16-block wire line should run out of dust power before reaching the lamp"
        );
        let winner = report
            .fastest_passing
            .as_ref()
            .expect("structural GA should insert a BufferRepeater to repair the signal line");
        assert!(winner.all_passed());
        assert!(
            winner
                .edits
                .iter()
                .any(|e| e.to.starts_with("minecraft:repeater[delay=1,facing=west")),
            "expected a west-facing BufferRepeater edit, got {:?}",
            winner.edits
        );
    }

    #[test]
    fn extract_pareto_frontier_separates_dominated_and_nondominated_tradeoffs() {
        let make_cand = |id: u8, pass_rate: f64, settle: u64, blocks: usize, delay: u32| {
            ParetoCandidate {
                genome: StructuralGenome { alleles: vec![id] },
                objectives: ParetoObjective {
                    pass_rate,
                    settle_ticks: settle,
                    active_blocks: blocks,
                    delay_sum: delay,
                },
                passed_scenarios: usize::from(pass_rate >= 1.0),
                total_scenarios: 1,
                edits: Vec::new(),
                rank: 99,
                crowding_distance: 0.0,
            }
        };

        let candidates = vec![
            // 1: Fastest passing (non-dominated)
            make_cand(1, 1.0, 2, 10, 1),
            // 2: Smallest passing (non-dominated)
            make_cand(2, 1.0, 6, 4, 3),
            // 3: Balanced passing (non-dominated)
            make_cand(3, 1.0, 4, 6, 2),
            // 4: Strictly dominated by 2 (same pass/settle/delay, worse blocks) & 3
            make_cand(4, 1.0, 6, 8, 3),
            // 5: Partial-pass but strictly faster & smaller than all passing (non-dominated)
            make_cand(5, 0.5, 1, 2, 0),
            // 6: Dominated by 1, 2, 3, and 5
            make_cand(6, 0.5, 8, 12, 4),
            // Duplicate genome of 1 (should be deduplicated)
            make_cand(1, 1.0, 2, 10, 1),
        ];

        let frontier = extract_pareto_frontier(&candidates);
        let ids: Vec<u8> = frontier.iter().map(|c| c.genome.alleles[0]).collect();
        assert_eq!(ids, vec![1, 3, 2, 5]);
        for c in &frontier {
            assert_eq!(c.rank, 0);
            assert!(c.crowding_distance.is_finite());
            assert!(c.crowding_distance > 0.0);
        }
    }

    #[test]
    fn structural_ga_with_simd_prefilter_fast_screens_pure_parametric_variants() {
        use crate::evolve::{SimdOutputExpectation, SimdTimedInput};

        // 4-repeater chain with a tight 6-tick deadline: pure delay=1..=4
        // repeater chains take >= 8gt and are fast-rejected by the SIMD/GPU
        // prefilter, while BypassToWire variants pass on full mc-tick!
        let scenario = Scenario {
            origin: [0, 0, 0],
            warmup_ticks: 0,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [1, 1, 1] },
            }],
            settle_ticks: 6,
            stop_on_quiescent: true,
            ..Scenario::default()
        };
        let simd_scen = SimdEvalScenario {
            inputs: vec![SimdTimedInput {
                tick: 0,
                input_index: 0,
                powered: true,
            }],
            settle_ticks: 6,
            require_settle: true,
            expected_outputs: vec![SimdOutputExpectation {
                output_index: 0,
                expected_on: true,
            }],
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

        let engine = StructuralEvolutionEngine::new(StructuralConfig {
            population: 24,
            generations: 6,
            threads: 4,
            include_wires: false,
            use_simd_prefilter: true,
            ..StructuralConfig::default()
        });
        let report = engine.evolve_with_simd_prefilter(
            &[scenario],
            &checks,
            &[simd_scen],
            &[Pos::new(1, 1, 1)],
            &[Pos::new(6, 1, 1)],
            make_overbuffered_repeater_chain,
        );

        assert!(!report.baseline.all_passed());
        assert!(
            report.simd_prefiltered_evals > 0,
            "expected SIMD/GPU pre-filter to screen pure-parametric candidates"
        );
        let winner = report
            .fastest_passing
            .as_ref()
            .expect("structural GA should discover wire bypass beating the 6gt deadline");
        assert!(winner.all_passed());
        assert!(winner.objectives.settle_ticks <= 6);
    }
}
