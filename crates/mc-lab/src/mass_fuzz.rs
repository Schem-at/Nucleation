//! High-throughput checkpoint-pooled mass seed fuzzer for sweeping
//! 10,000–100,000+ RNG seeds in search of rare shulker, dropper, item-trajectory,
//! and timing failures.
//!
//! Each worker thread builds the base [`Simulation`] **once**, runs warmup
//! **once**, captures a [`mc_tick::Checkpoint`] and [`Baseline`] **once**, and
//! pre-sorts the scenario's timed actions **once**. Every candidate seed then
//! executes in-place via `sim.restore(&cp)` + `sim.set_rng_seed(seed)` with
//! chunked work-stealing and zero per-seed world or scenario allocation on the
//! passing hot path.
//!
//! Includes early-stop policies ([`MassStopPolicy`]), deterministic deduplicated
//! failure clustering ([`MassFailureCluster`]), exact Wilson 95% confidence
//! intervals ([`WilsonInterval`]), and JSON / human-readable summary reporting.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use mc_tick::{Bounds, Simulation, StopReason};
use serde::{Deserialize, Serialize};

use crate::check::{Baseline, CheckFailure, CheckSet};
use crate::scenario::{apply_action, count_total_items, RunSummary, Scenario, TimedAction};

/// Exact standard-normal critical value for a two-sided 95% confidence interval.
const Z_95: f64 = 1.959_963_984_540_054;

/// Early-termination policy for a [`MassFuzzer`] campaign.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "policy", content = "limit", rename_all = "snake_case")]
pub enum MassStopPolicy {
    /// Evaluate every seed in the sweep for an exact failure-rate estimate and
    /// tightest Wilson confidence interval.
    #[default]
    RunAll,
    /// Stop as soon as at least `limit` total failing seeds have been observed.
    StopAfterTotalFailures(usize),
    /// Stop as soon as at least `limit` distinct failure signatures have been
    /// discovered.
    StopAfterUniqueSignatures(usize),
}

/// Wilson score binomial confidence interval for a failure or reliability rate.
///
/// Unlike the naive Wald interval (`p ± z * sqrt(p(1-p)/n)`), the Wilson score
/// interval remains accurate and well-behaved for extreme probabilities,
/// including `0` failures out of `10,000+` seeds (`upper ≈ z^2 / (n + z^2)`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WilsonInterval {
    /// Empirical point estimate `events / total` in `[0.0, 1.0]`.
    pub point_estimate: f64,
    /// Lower confidence bound in `[0.0, 1.0]`.
    pub lower: f64,
    /// Upper confidence bound in `[0.0, 1.0]`.
    pub upper: f64,
    /// Nominal confidence level (e.g. `0.95` for 95% CI).
    pub confidence_level: f64,
}

impl WilsonInterval {
    /// Compute the two-sided 95% Wilson score confidence interval for `events`
    /// occurrences out of `total` trials.
    pub fn from_counts(events: usize, total: usize) -> Self {
        Self::from_counts_with_z(events, total, Z_95, 0.95)
    }

    /// Compute a two-sided Wilson score confidence interval with custom `z`
    /// score and nominal `confidence_level`.
    pub fn from_counts_with_z(events: usize, total: usize, z: f64, confidence_level: f64) -> Self {
        if total == 0 {
            return Self {
                point_estimate: 0.0,
                lower: 0.0,
                upper: 1.0,
                confidence_level,
            };
        }
        let n = total as f64;
        let k = events.min(total) as f64;
        let p = k / n;
        let z2 = z * z;
        let denom = 1.0 + z2 / n;
        let center = (p + z2 / (2.0 * n)) / denom;
        let half = (z * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt()) / denom;
        Self {
            point_estimate: p,
            lower: (center - half).clamp(0.0, 1.0),
            upper: (center + half).clamp(0.0, 1.0),
            confidence_level,
        }
    }

    /// Return the complementary interval `[1 - upper, 1 - lower]` (e.g. convert
    /// a failure-rate CI into a reliability CI).
    pub fn complement(self) -> Self {
        Self {
            point_estimate: (1.0 - self.point_estimate).clamp(0.0, 1.0),
            lower: (1.0 - self.upper).clamp(0.0, 1.0),
            upper: (1.0 - self.lower).clamp(0.0, 1.0),
            confidence_level: self.confidence_level,
        }
    }
}

/// Configuration for [`MassFuzzer`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct MassFuzzConfig {
    /// Worker thread count (`0` = all available hardware threads).
    pub threads: usize,
    /// Number of consecutive seeds claimed per atomic work-steal batch
    /// (default `32`; automatically shrunk when total seeds are small).
    pub chunk_size: usize,
    /// Early-stop policy (default [`MassStopPolicy::RunAll`]).
    pub stop_policy: MassStopPolicy,
    /// Maximum sample failing seeds retained per failure cluster (default `8`).
    pub max_sample_seeds: usize,
    /// Enable `live_wire_plans` on pooled simulations (default `false`).
    pub live_wire_plans: bool,
    /// Enable opt-in fast wire-network collapsing on pooled simulations
    /// (default `false`).
    pub fast_wire: bool,
}

impl Default for MassFuzzConfig {
    fn default() -> Self {
        Self {
            threads: 0,
            chunk_size: 32,
            stop_policy: MassStopPolicy::RunAll,
            max_sample_seeds: 8,
            live_wire_plans: false,
            fast_wire: false,
        }
    }
}

/// One deduplicated failure mode discovered by [`MassFuzzer`], carrying its
/// empirical frequency, sample failing seeds, and the first minimal reproducing
/// [`Scenario`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MassFailureCluster {
    /// Checker name (`no_escaped_items`, `item_conservation`, etc.).
    pub kind: String,
    /// Deduplication signature emitted by the failing [`crate::Check`].
    pub signature: String,
    /// Number of evaluated seeds that hit this exact signature.
    pub count: usize,
    /// Percentage of evaluated seeds hitting this cluster (`count / total_runs * 100`).
    pub rate_pct: f64,
    /// First (lowest-index) failing seed observed for this cluster.
    pub first_seed: i64,
    /// Up to `max_sample_seeds` distinct failing seeds hitting this cluster.
    pub sample_seeds: Vec<i64>,
    /// Diagnostic message from the first failing seed.
    pub message: String,
    /// Self-contained reproducible [`Scenario`] for [`crate::LabRunner::replay`].
    pub first_scenario: Scenario,
}

/// Complete statistical and diagnostic report from a [`MassFuzzer`] sweep.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MassFuzzReport {
    /// Total seeds requested in the sweep specification.
    pub seeds_requested: usize,
    /// Total seeds actually executed before completion or early stop.
    pub total_runs: usize,
    /// Seeds that passed every check in the [`CheckSet`].
    pub passed: usize,
    /// Seeds that failed at least one check.
    pub failed: usize,
    /// Empirical reliability percentage (`passed / total_runs * 100.0`).
    pub reliability_pct: f64,
    /// Empirical failure percentage (`failed / total_runs * 100.0`).
    pub failure_rate_pct: f64,
    /// Two-sided Wilson 95% confidence interval for the true failure probability.
    pub failure_rate_ci_95: WilsonInterval,
    /// Two-sided Wilson 95% confidence interval for the true pass reliability.
    pub reliability_ci_95: WilsonInterval,
    /// Whether the campaign terminated early due to [`Self::stop_policy`].
    pub stopped_early: bool,
    /// Active early-stop policy for this run.
    pub stop_policy: MassStopPolicy,
    /// Sum of post-warmup game ticks simulated across all workers.
    pub total_ticks: u64,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: f64,
    /// Number of worker threads spawned.
    pub worker_threads: usize,
    /// Seeds evaluated per wall-clock second.
    pub seeds_per_sec: f64,
    /// Aggregate simulated ticks per wall-clock second across all cores.
    pub aggregate_tps: f64,
    /// Deduplicated failure clusters sorted by frequency descending.
    pub clusters: Vec<MassFailureCluster>,
}

impl MassFuzzReport {
    /// Serialize this report as pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Format a concise multi-line human-readable summary of the fuzzing run.
    pub fn format_summary(&self) -> String {
        let mut out = String::with_capacity(512);
        let _ = writeln!(
            out,
            "MassFuzz Report: {}/{} seeds run ({} passed, {} failed, {:.4}% reliable){}",
            self.total_runs,
            self.seeds_requested,
            self.passed,
            self.failed,
            self.reliability_pct,
            if self.stopped_early {
                " [EARLY STOP]"
            } else {
                ""
            }
        );
        let _ = writeln!(
            out,
            "  Failure Rate : {:.5}% (Wilson 95% CI: [{:.5}%, {:.5}%])",
            self.failure_rate_pct,
            self.failure_rate_ci_95.lower * 100.0,
            self.failure_rate_ci_95.upper * 100.0,
        );
        let _ = writeln!(
            out,
            "  Throughput   : {:.1} seeds/s | {:.0} agg TPS | {:.1} ms ({} threads)",
            self.seeds_per_sec, self.aggregate_tps, self.elapsed_ms, self.worker_threads,
        );
        if self.clusters.is_empty() {
            let _ = writeln!(out, "  Clusters     : none (0 failures)");
        } else {
            let _ = writeln!(out, "  Clusters     : {} unique signature(s)", self.clusters.len());
            for (i, c) in self.clusters.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "    #{}: [{}] {} ({} hits, {:.4}%, first_seed={}) — {}",
                    i + 1,
                    c.kind,
                    c.signature,
                    c.count,
                    c.rate_pct,
                    c.first_seed,
                    c.message,
                );
            }
        }
        out
    }
}

/// Checkpoint-pooled, zero-allocation multi-core mass seed fuzzer.
#[derive(Debug, Clone, Copy, Default)]
pub struct MassFuzzer {
    config: MassFuzzConfig,
}

impl MassFuzzer {
    /// Create a new [`MassFuzzer`] sized to all available CPU cores.
    pub fn new() -> Self {
        Self {
            config: MassFuzzConfig::default(),
        }
    }

    /// Create a [`MassFuzzer`] from an explicit [`MassFuzzConfig`].
    pub fn with_config(config: MassFuzzConfig) -> Self {
        Self { config }
    }

    /// Override worker thread count (`0` = all available hardware threads).
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.config.threads = threads;
        self
    }

    /// Override atomic work-stealing chunk size (minimum `1`).
    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        self.config.chunk_size = chunk_size.max(1);
        self
    }

    /// Configure early-stop policy.
    pub fn with_stop_policy(mut self, stop_policy: MassStopPolicy) -> Self {
        self.config.stop_policy = stop_policy;
        self
    }

    /// Configure maximum sample failing seeds retained per cluster.
    pub fn with_max_sample_seeds(mut self, max_sample_seeds: usize) -> Self {
        self.config.max_sample_seeds = max_sample_seeds.max(1);
        self
    }

    /// Enable or disable `live_wire_plans` on pooled worker simulations.
    pub fn with_live_wire_plans(mut self, enabled: bool) -> Self {
        self.config.live_wire_plans = enabled;
        self
    }

    /// Enable or disable opt-in fast wire collapsing on pooled worker
    /// simulations.
    pub fn with_fast_wire(mut self, enabled: bool) -> Self {
        self.config.fast_wire = enabled;
        self
    }

    /// Sweep `count` consecutive RNG seeds starting at `start_seed` in O(1)
    /// schedule memory.
    ///
    /// Each worker thread calls `make_sim(base.origin)` **once**, warms it up,
    /// captures a [`mc_tick::Checkpoint`] + [`Baseline`], and reuses them for
    /// every stolen seed via `sim.restore(&cp)` + `sim.set_rng_seed(seed)`.
    pub fn fuzz_seed_range<F>(
        &self,
        base: &Scenario,
        start_seed: i64,
        count: usize,
        checks: &CheckSet,
        make_sim: F,
    ) -> MassFuzzReport
    where
        F: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
    {
        self.fuzz_indexed(
            base,
            count,
            |idx| start_seed.wrapping_add(idx as i64),
            checks,
            make_sim,
        )
    }

    /// Sweep an explicit slice of arbitrary `i64` RNG seeds.
    pub fn fuzz_seeds<F>(
        &self,
        base: &Scenario,
        seeds: &[i64],
        checks: &CheckSet,
        make_sim: F,
    ) -> MassFuzzReport
    where
        F: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
    {
        self.fuzz_indexed(base, seeds.len(), |idx| seeds[idx], checks, make_sim)
    }

    fn fuzz_indexed<S, F>(
        &self,
        base: &Scenario,
        count: usize,
        seed_at: S,
        checks: &CheckSet,
        make_sim: F,
    ) -> MassFuzzReport
    where
        S: Fn(usize) -> i64 + Sync,
        F: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
    {
        let t0 = Instant::now();
        let stop_policy = self.config.stop_policy;
        if count == 0 {
            let fail_ci = WilsonInterval::from_counts(0, 0);
            return MassFuzzReport {
                seeds_requested: 0,
                total_runs: 0,
                passed: 0,
                failed: 0,
                reliability_pct: 100.0,
                failure_rate_pct: 0.0,
                failure_rate_ci_95: fail_ci,
                reliability_ci_95: fail_ci.complement(),
                stopped_early: false,
                stop_policy,
                total_ticks: 0,
                elapsed_ms: 0.0,
                worker_threads: 0,
                seeds_per_sec: 0.0,
                aggregate_tps: 0.0,
                clusters: Vec::new(),
            };
        }

        let hw_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let workers = if self.config.threads == 0 {
            hw_threads
        } else {
            self.config.threads.min(crate::MAX_THREADS)
        }
        .min(count)
        .max(1);

        // Keep chunks small enough that all workers stay evenly balanced and
        // early-stop policies halt promptly, while amortizing atomic increments
        // on 10k-100k+ seed sweeps.
        let max_balanced_chunk = (count / (workers * 4)).max(1);
        let chunk_size = if stop_policy == MassStopPolicy::RunAll {
            self.config.chunk_size.max(1).min(max_balanced_chunk)
        } else {
            self.config.chunk_size.clamp(1, 8).min(max_balanced_chunk)
        };

        // Pre-sort actions once so the inner seed loop performs zero heap allocations.
        let mut sorted_actions = base.actions.clone();
        sorted_actions.sort_by_key(|a| a.tick);
        let max_samples = self.config.max_sample_seeds.max(1);
        let live_wire_plans = self.config.live_wire_plans;
        let fast_wire = self.config.fast_wire;

        let next = AtomicUsize::new(0);
        let stop_flag = AtomicBool::new(false);

        struct ClusterAcc {
            kind: String,
            signature: String,
            count: usize,
            first_idx: usize,
            first_seed: i64,
            sample_seeds: Vec<(usize, i64)>,
            message: String,
        }

        struct SharedState {
            total_runs: usize,
            passed: usize,
            failed: usize,
            total_ticks: u64,
            stopped_early: bool,
            clusters: BTreeMap<String, ClusterAcc>,
        }

        let shared = Mutex::new(SharedState {
            total_runs: 0,
            passed: 0,
            failed: 0,
            total_ticks: 0,
            stopped_early: false,
            clusters: BTreeMap::new(),
        });

        let merge_hit = |map: &mut BTreeMap<String, ClusterAcc>,
                         idx: usize,
                         seed: i64,
                         fail: CheckFailure| {
            map.entry(fail.signature.clone())
                .and_modify(|acc| {
                    acc.count += 1;
                    if idx < acc.first_idx {
                        acc.first_idx = idx;
                        acc.first_seed = seed;
                        acc.message = fail.message.clone();
                    }
                    if acc.sample_seeds.len() < max_samples {
                        acc.sample_seeds.push((idx, seed));
                    } else if let Some((max_pos, &(worst_idx, _))) = acc
                        .sample_seeds
                        .iter()
                        .enumerate()
                        .max_by_key(|&(_, &(i, _))| i)
                    {
                        if idx < worst_idx {
                            acc.sample_seeds[max_pos] = (idx, seed);
                        }
                    }
                })
                .or_insert_with(|| ClusterAcc {
                    kind: fail.kind,
                    signature: fail.signature,
                    count: 1,
                    first_idx: idx,
                    first_seed: seed,
                    sample_seeds: vec![(idx, seed)],
                    message: fail.message,
                });
        };

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    // Per-thread map_init equivalent: construct Simulation,
                    // warm up, capture Checkpoint + Baseline exactly ONCE!
                    let (mut sim, bounds) = make_sim(base.origin);
                    if live_wire_plans {
                        sim.world_mut().set_live_wire_plans(true);
                    }
                    if fast_wire {
                        sim.set_fast_wire(true);
                    }
                    if base.warmup_ticks > 0 {
                        sim.run(base.warmup_ticks);
                    }
                    let cp = sim.checkpoint();
                    let baseline = Baseline::capture(&sim, bounds);

                    let mut local_runs = 0usize;
                    let mut local_passed = 0usize;
                    let mut local_failed = 0usize;
                    let mut local_ticks = 0u64;
                    let mut local_clusters: BTreeMap<String, ClusterAcc> = BTreeMap::new();

                    'outer: loop {
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let start = next.fetch_add(chunk_size, Ordering::Relaxed);
                        if start >= count {
                            break;
                        }
                        let end = (start + chunk_size).min(count);

                        for idx in start..end {
                            if stop_policy != MassStopPolicy::RunAll
                                && stop_flag.load(Ordering::Relaxed)
                            {
                                break 'outer;
                            }
                            let seed = seed_at(idx);
                            sim.restore(&cp);
                            sim.set_rng_seed(seed);

                            let summary = execute_prepared(
                                &mut sim,
                                &sorted_actions,
                                base.settle_ticks,
                                base.stop_on_quiescent,
                            );
                            let outcome = checks.verify(&sim, &baseline, &summary);

                            local_runs += 1;
                            local_ticks += summary.ticks_run;
                            match outcome {
                                Ok(()) => {
                                    local_passed += 1;
                                }
                                Err(fail) => {
                                    if stop_policy == MassStopPolicy::RunAll {
                                        local_failed += 1;
                                        merge_hit(&mut local_clusters, idx, seed, fail);
                                    } else {
                                        let mut guard =
                                            shared.lock().expect("mass_fuzz lock poisoned");
                                        guard.failed += 1;
                                        merge_hit(&mut guard.clusters, idx, seed, fail);
                                        let reached = match stop_policy {
                                            MassStopPolicy::RunAll => false,
                                            MassStopPolicy::StopAfterTotalFailures(limit) => {
                                                guard.failed >= limit
                                            }
                                            MassStopPolicy::StopAfterUniqueSignatures(limit) => {
                                                guard.clusters.len() >= limit
                                            }
                                        };
                                        if reached {
                                            guard.stopped_early = true;
                                            stop_flag.store(true, Ordering::Relaxed);
                                            break 'outer;
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let mut guard = shared.lock().expect("mass_fuzz lock poisoned");
                    guard.total_runs += local_runs;
                    guard.passed += local_passed;
                    guard.failed += local_failed;
                    guard.total_ticks += local_ticks;
                    for (sig, acc) in local_clusters {
                        guard
                            .clusters
                            .entry(sig)
                            .and_modify(|existing| {
                                existing.count += acc.count;
                                if acc.first_idx < existing.first_idx {
                                    existing.first_idx = acc.first_idx;
                                    existing.first_seed = acc.first_seed;
                                    existing.message = acc.message.clone();
                                }
                                existing.sample_seeds.extend(acc.sample_seeds.iter().copied());
                                existing.sample_seeds.sort_unstable_by_key(|&(i, _)| i);
                                existing.sample_seeds.truncate(max_samples);
                            })
                            .or_insert(acc);
                    }
                });
            }
        });

        let elapsed = t0.elapsed();
        let secs = elapsed.as_secs_f64();
        let state = shared.into_inner().expect("mass_fuzz lock poisoned");

        let total_runs = state.total_runs;
        let passed = state.passed;
        let failed = state.failed;
        let reliability_pct = if total_runs > 0 {
            (passed as f64 / total_runs as f64) * 100.0
        } else {
            100.0
        };
        let failure_rate_pct = if total_runs > 0 {
            (failed as f64 / total_runs as f64) * 100.0
        } else {
            0.0
        };
        let failure_rate_ci_95 = WilsonInterval::from_counts(failed, total_runs);
        let reliability_ci_95 = failure_rate_ci_95.complement();

        let mut clusters: Vec<MassFailureCluster> = state
            .clusters
            .into_values()
            .map(|mut acc| {
                acc.sample_seeds.sort_unstable_by_key(|&(i, _)| i);
                acc.sample_seeds.truncate(max_samples);
                let sample_seeds: Vec<i64> =
                    acc.sample_seeds.into_iter().map(|(_, s)| s).collect();
                let mut first_scenario = base.clone();
                first_scenario.rng_seed = Some(acc.first_seed);
                first_scenario.label = Some(format!("seed={}", acc.first_seed));
                let rate_pct = if total_runs > 0 {
                    (acc.count as f64 / total_runs as f64) * 100.0
                } else {
                    0.0
                };
                MassFailureCluster {
                    kind: acc.kind,
                    signature: acc.signature,
                    count: acc.count,
                    rate_pct,
                    first_seed: acc.first_seed,
                    sample_seeds,
                    message: acc.message,
                    first_scenario,
                }
            })
            .collect();
        clusters.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.signature.cmp(&b.signature))
        });

        MassFuzzReport {
            seeds_requested: count,
            total_runs,
            passed,
            failed,
            reliability_pct,
            failure_rate_pct,
            failure_rate_ci_95,
            reliability_ci_95,
            stopped_early: state.stopped_early && total_runs < count,
            stop_policy,
            total_ticks: state.total_ticks,
            elapsed_ms: secs * 1000.0,
            worker_threads: workers,
            seeds_per_sec: if secs > 0.0 {
                total_runs as f64 / secs
            } else {
                0.0
            },
            aggregate_tps: if secs > 0.0 {
                state.total_ticks as f64 / secs
            } else {
                0.0
            },
            clusters,
        }
    }
}

/// Zero-allocation scenario executor for pre-sorted actions (used on the
/// checkpoint-pooled inner loop).
#[inline]
fn execute_prepared(
    sim: &mut Simulation,
    sorted_actions: &[TimedAction],
    settle_ticks: u64,
    stop_on_quiescent: bool,
) -> RunSummary {
    let start_tick = sim.tick_count();
    let mut elapsed = 0u64;
    let mut last_reason = StopReason::Completed;
    let mut action_err: Option<String> = None;

    for timed in sorted_actions {
        if timed.tick > elapsed {
            let gap = timed.tick - elapsed;
            last_reason = sim.run(gap);
            elapsed = timed.tick;
            if sim.refusal().is_some()
                || matches!(
                    last_reason,
                    StopReason::Unsupported | StopReason::EventChainLimit
                )
            {
                break;
            }
        }
        if let Err(e) = apply_action(sim, &timed.action) {
            action_err = Some(e);
            break;
        }
    }

    if action_err.is_none()
        && sim.refusal().is_none()
        && !matches!(
            last_reason,
            StopReason::Unsupported | StopReason::EventChainLimit
        )
        && settle_ticks > 0
    {
        last_reason = if stop_on_quiescent {
            sim.run_until_quiescent(settle_ticks)
        } else {
            sim.run(settle_ticks)
        };
    }

    let ticks_run = sim.tick_count().saturating_sub(start_tick);
    let refusal = action_err.or_else(|| sim.refusal().map(ToString::to_string));
    RunSummary {
        ticks_run,
        stop_reason: last_reason,
        refusal,
        lingering_items: sim.item_entities().len(),
        total_items: count_total_items(sim),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{ItemConservation, NoLingeringItems, NoRefusal};
    use crate::runner::LabRunner;
    use crate::scenario::{Action, TimedAction};
    use crate::sweep::seed_sweep;
    use mc_tick::inventory::{Inventory, ItemStack};
    use mc_tick::{intern_companions, register_all_at, Bounds, Pos, Simulation};

    fn make_dropper_catch_rig(origin: [i32; 3]) -> (Simulation, Bounds) {
        let bounds = Bounds::new(Pos::new(0, 0, 0), Pos::new(5, 4, 4));
        let mut sim = Simulation::new(Bounds::new(Pos::new(-2, -2, -2), Pos::new(7, 6, 6)));
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let dropper = sim
            .registry_mut()
            .intern("minecraft:dropper[facing=east,triggered=false]")
            .unwrap();
        let hopper = sim
            .registry_mut()
            .intern("minecraft:hopper[enabled=true,facing=down]")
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
        let (solidity, frictions, heights, webs) = mc_tick::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(solidity, frictions, heights, webs);

        for x in 0..=5 {
            for z in 0..=4 {
                sim.world_mut().set(Pos::new(x, 0, z), stone);
            }
        }
        sim.world_mut().set(Pos::new(0, 1, 2), stone);
        sim.world_mut().set(Pos::new(0, 2, 2), lever);
        sim.world_mut().set(Pos::new(1, 2, 2), dropper);
        sim.mark_block_entity(Pos::new(1, 2, 2));
        sim.set_inventory(
            Pos::new(1, 2, 2),
            Inventory {
                slots: 9,
                stacks: vec![ItemStack {
                    slot: 0,
                    id: "minecraft:white_shulker_box".into(),
                    count: 1,
                    contents: None,
                }],
                blocked_slots: 0,
            },
        );

        sim.world_mut().set(Pos::new(3, 1, 2), hopper);
        sim.mark_block_entity(Pos::new(3, 1, 2));
        sim.add_block_entity_ticker(Pos::new(3, 1, 2));
        sim.set_inventory(Pos::new(3, 1, 2), Inventory::empty(5));

        sim.discard_recording();
        (sim, bounds)
    }

    fn base_dropper_scenario() -> Scenario {
        Scenario {
            schematic: Some("dropper_catch_rig".into()),
            origin: [0, 0, 0],
            rng_seed: None,
            warmup_ticks: 2,
            actions: vec![TimedAction {
                tick: 0,
                action: Action::UseBlock { pos: [0, 2, 2] },
            }],
            settle_ticks: 60,
            stop_on_quiescent: false,
            label: None,
        }
    }

    #[test]
    fn mass_fuzzer_matches_lab_runner_bit_for_bit() {
        let base = base_dropper_scenario();
        let checks = CheckSet::new()
            .with(NoRefusal)
            .with(ItemConservation)
            .with(NoLingeringItems { max_allowed: 0 });

        let sweep = seed_sweep(0, 256);
        let lab_report = LabRunner::new()
            .with_threads(4)
            .run_sweep(&base, &sweep, &checks, make_dropper_catch_rig);

        let mass_report = MassFuzzer::new()
            .with_threads(4)
            .with_chunk_size(16)
            .fuzz_seed_range(&base, 0, 256, &checks, make_dropper_catch_rig);

        assert_eq!(mass_report.total_runs, lab_report.total_runs);
        assert_eq!(mass_report.passed, lab_report.passed);
        assert_eq!(mass_report.failed, lab_report.failed);
        assert_eq!(mass_report.total_ticks, lab_report.total_ticks);
        assert_eq!(mass_report.clusters.len(), lab_report.clusters.len());
        assert!(!mass_report.stopped_early);

        for (mc, lc) in mass_report.clusters.iter().zip(lab_report.clusters.iter()) {
            assert_eq!(mc.signature, lc.signature);
            assert_eq!(mc.count, lc.count);
            assert_eq!(mc.kind, lc.kind);
            // Every reproducing scenario must replay bit-identically via LabRunner::replay.
            let replay = LabRunner::replay(&mc.first_scenario, &checks, make_dropper_catch_rig);
            let fail = replay.failure.expect("replayed scenario must fail");
            assert_eq!(fail.signature, mc.signature);
        }

        // Verify Wilson 95% CI brackets empirical failure probability.
        let p = mass_report.failed as f64 / mass_report.total_runs as f64;
        assert!(mass_report.failure_rate_ci_95.lower <= p);
        assert!(mass_report.failure_rate_ci_95.upper >= p);
        assert!(
            (mass_report.failure_rate_ci_95.point_estimate - p).abs() < 1e-12
        );

        // Verify JSON and summary rendering.
        let json = mass_report.to_json_pretty().unwrap();
        let roundtrip: MassFuzzReport = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip.passed, mass_report.passed);
        assert_eq!(roundtrip.failed, mass_report.failed);
        let summary = mass_report.format_summary();
        assert!(summary.contains("Wilson 95% CI"));
        assert!(summary.contains("seeds/s"));
    }

    #[test]
    fn mass_fuzzer_early_stop_policies_halt_promptly() {
        let base = base_dropper_scenario();
        let checks = CheckSet::new()
            .with(NoRefusal)
            .with(ItemConservation)
            .with(NoLingeringItems { max_allowed: 0 });

        let total_stop = MassFuzzer::new()
            .with_threads(2)
            .with_stop_policy(MassStopPolicy::StopAfterTotalFailures(3))
            .fuzz_seed_range(&base, 0, 2000, &checks, make_dropper_catch_rig);
        assert!(
            total_stop.failed >= 3,
            "expected >= 3 failures, got failed={} total_runs={}",
            total_stop.failed,
            total_stop.total_runs
        );
        assert!(
            total_stop.total_runs < 2000,
            "expected early stop before 2000 seeds, ran {}",
            total_stop.total_runs
        );
        assert!(total_stop.stopped_early);

        let unique_stop = MassFuzzer::new()
            .with_threads(2)
            .with_stop_policy(MassStopPolicy::StopAfterUniqueSignatures(1))
            .fuzz_seed_range(&base, 0, 2000, &checks, make_dropper_catch_rig);
        assert!(!unique_stop.clusters.is_empty());
        assert!(unique_stop.total_runs < 2000);
        assert!(unique_stop.stopped_early);
    }

    #[test]
    fn wilson_interval_handles_zero_all_and_balanced_counts() {
        // Zero failures in 10,000 trials: upper bound ≈ z^2 / (n + z^2) ≈ 0.000384
        let zero = WilsonInterval::from_counts(0, 10_000);
        assert_eq!(zero.point_estimate, 0.0);
        assert_eq!(zero.lower, 0.0);
        assert!(zero.upper > 0.00035 && zero.upper < 0.00042);

        // 100% failures: lower bound < 1.0, upper == 1.0
        let all = WilsonInterval::from_counts(100, 100);
        assert_eq!(all.point_estimate, 1.0);
        assert_eq!(all.upper, 1.0);
        assert!(all.lower > 0.95 && all.lower < 0.98);

        // 50% in 1000 trials: symmetric around 0.5
        let half = WilsonInterval::from_counts(500, 1000);
        assert!((half.point_estimate - 0.5).abs() < 1e-12);
        assert!(((half.lower + half.upper) * 0.5 - 0.5).abs() < 1e-12);
        assert!(half.lower > 0.46 && half.upper < 0.54);
    }
}
