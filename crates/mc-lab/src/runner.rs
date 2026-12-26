//! Multi-core work-stealing [`LabRunner`] for fuzzing, reliability testing,
//! locationality sweeps, and deterministic failure replay.
//!
//! Uses `std::thread::scope` + `AtomicUsize` work-stealing with **zero**
//! external concurrency dependencies and `#![forbid(unsafe_code)]`.
//!
//! When all candidates share the same world origin (e.g. `seed_sweep` or
//! `spam_click_sweep`), each worker thread constructs **one** [`Simulation`],
//! warms it up, captures a [`mc_tick::Checkpoint`] + [`Baseline`], and reuses
//! them across every candidate via `sim.restore(&cp)` for zero per-candidate
//! world allocation.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mc_tick::{Bounds, Simulation};
use serde::{Deserialize, Serialize};

use crate::check::{Baseline, CheckFailure, CheckSet};
use crate::scenario::{execute_scenario, RunSummary, Scenario};
use crate::sweep::Perturbation;

/// Early-termination policy for a fuzz/sweep campaign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopPolicy {
    /// Evaluate every candidate in the sweep to measure exact reliability %.
    RunAll,
    /// Stop as soon as `max_failures` total failures have been observed.
    StopAfterTotalFailures(usize),
    /// Stop once `max_unique` distinct failure signatures have been found.
    StopAfterUniqueFailures(usize),
}

/// One deduplicated failure mode discovered during a sweep, carrying the first
/// minimal reproducing [`Scenario`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailureCluster {
    /// Checker name (`no_escaped_items`, `item_conservation`, etc.).
    pub kind: String,
    /// Deduplication signature.
    pub signature: String,
    /// How many candidates hit this exact failure signature.
    pub count: usize,
    /// Human-readable message from the first failing candidate.
    pub message: String,
    /// Self-contained reproducing [`Scenario`] for the first failing candidate.
    pub first_scenario: Scenario,
}

/// Complete summary report from a [`LabRunner`] campaign.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LabReport {
    /// Total candidates executed before completion or early stop.
    pub total_runs: usize,
    /// Candidates that satisfied every [`crate::check::Check`].
    pub passed: usize,
    /// Candidates that failed at least one check.
    pub failed: usize,
    /// `passed / total_runs * 100.0` (or `100.0` when `total_runs == 0`).
    pub reliability_pct: f64,
    /// Sum of simulated ticks across all candidates.
    pub total_ticks: u64,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: f64,
    /// Number of worker threads used.
    pub worker_threads: usize,
    /// Aggregate simulated ticks per second across all cores.
    pub aggregate_tps: f64,
    /// Candidate scenarios evaluated per wall-clock second.
    pub runs_per_sec: f64,
    /// Distinct failure modes sorted by frequency (most common first).
    pub clusters: Vec<FailureCluster>,
}

/// Detailed result of replaying one concrete [`Scenario`].
#[derive(Debug, Clone)]
pub struct ReplayResult {
    /// The scenario that was executed.
    pub scenario: Scenario,
    /// Post-run telemetry.
    pub summary: RunSummary,
    /// First failing check, or `None` if all checks passed.
    pub failure: Option<CheckFailure>,
    /// Wall-clock execution time.
    pub elapsed: Duration,
}

/// Parallel work-stealing runner for executing [`Perturbation`] sweeps against
/// a base [`Scenario`] and [`CheckSet`].
#[derive(Debug, Clone, Copy)]
pub struct LabRunner {
    threads: usize,
    stop_policy: StopPolicy,
}

impl Default for LabRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl LabRunner {
    /// Create a runner sized to all available CPU cores with [`StopPolicy::RunAll`].
    pub fn new() -> Self {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        Self {
            threads,
            stop_policy: StopPolicy::RunAll,
        }
    }

    /// Override worker thread count (between `1` and [`crate::MAX_THREADS`]).
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = threads.clamp(1, crate::MAX_THREADS);
        self
    }

    /// Configure early-stop policy.
    pub fn with_stop_policy(mut self, policy: StopPolicy) -> Self {
        self.stop_policy = policy;
        self
    }

    /// Run a sweep of `perturbations` on `base` using a factory
    /// `make_sim(origin) -> (Simulation, Bounds)`.
    ///
    /// Automatically chooses the zero-allocation per-thread [`mc_tick::Checkpoint`]
    /// fast path when no perturbation changes `origin`, and falls back to
    /// per-candidate origin construction when running locationality sweeps.
    pub fn run_sweep<F>(
        &self,
        base: &Scenario,
        perturbations: &[Perturbation],
        checks: &CheckSet,
        make_sim: F,
    ) -> LabReport
    where
        F: Fn([i32; 3]) -> (Simulation, Bounds) + Sync,
    {
        let n = perturbations.len();
        let t0 = Instant::now();
        if n == 0 {
            return LabReport {
                total_runs: 0,
                passed: 0,
                failed: 0,
                reliability_pct: 100.0,
                total_ticks: 0,
                elapsed_ms: 0.0,
                worker_threads: 0,
                aggregate_tps: 0.0,
                runs_per_sec: 0.0,
                clusters: Vec::new(),
            };
        }

        let varies_origin = perturbations.iter().any(|p| {
            p.origin
                .is_some_and(|o| o != base.origin)
        });

        let workers = self.threads.min(n).max(1);
        let next = AtomicUsize::new(0);
        let stop_flag = AtomicBool::new(false);
        let stop_policy = self.stop_policy;

        struct SharedState {
            total_runs: usize,
            passed: usize,
            failed: usize,
            total_ticks: u64,
            clusters: BTreeMap<String, FailureCluster>,
        }

        let shared = Mutex::new(SharedState {
            total_runs: 0,
            passed: 0,
            failed: 0,
            total_ticks: 0,
            clusters: BTreeMap::new(),
        });

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    // Per-thread reusable checkpoint when origin is fixed!
                    let mut cached = if !varies_origin {
                        let (mut sim, bounds) = make_sim(base.origin);
                        if base.warmup_ticks > 0 {
                            sim.run(base.warmup_ticks);
                        }
                        let cp = sim.checkpoint();
                        let baseline = Baseline::capture(&sim, bounds);
                        Some((sim, cp, baseline))
                    } else {
                        None
                    };

                    let mut local_runs = 0usize;
                    let mut local_passed = 0usize;
                    let mut local_failed = 0usize;
                    let mut local_ticks = 0u64;
                    let mut local_failures: Vec<(CheckFailure, Scenario)> = Vec::new();

                    loop {
                        if stop_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        if idx >= n {
                            break;
                        }
                        let scenario = perturbations[idx].apply(base);

                        let (summary, outcome) = if let Some((ref mut sim, ref cp, ref baseline)) =
                            cached
                        {
                            sim.restore(cp);
                            let summary = execute_scenario(sim, &scenario);
                            let outcome = checks.verify(sim, baseline, &summary);
                            (summary, outcome)
                        } else {
                            let (mut sim, bounds) = make_sim(scenario.origin);
                            if scenario.warmup_ticks > 0 {
                                sim.run(scenario.warmup_ticks);
                            }
                            let baseline = Baseline::capture(&sim, bounds);
                            let summary = execute_scenario(&mut sim, &scenario);
                            let outcome = checks.verify(&sim, &baseline, &summary);
                            (summary, outcome)
                        };

                        local_runs += 1;
                        local_ticks += summary.ticks_run;
                        match outcome {
                            Ok(()) => {
                                local_passed += 1;
                            }
                            Err(fail) => {
                                local_failed += 1;
                                if stop_policy != StopPolicy::RunAll {
                                    // Merge immediately to evaluate early-stop policy cleanly.
                                    let mut guard = shared.lock().expect("shared lock poisoned");
                                    record_failure(&mut guard.clusters, fail, scenario);
                                    guard.failed += 1;
                                    local_failed -= 1;
                                    let should_stop = match stop_policy {
                                        StopPolicy::RunAll => false,
                                        StopPolicy::StopAfterTotalFailures(max) => {
                                            guard.failed >= max
                                        }
                                        StopPolicy::StopAfterUniqueFailures(max) => {
                                            guard.clusters.len() >= max
                                        }
                                    };
                                    if should_stop {
                                        stop_flag.store(true, Ordering::Relaxed);
                                        break;
                                    }
                                } else {
                                    local_failures.push((fail, scenario));
                                }
                            }
                        }
                    }

                    let mut guard = shared.lock().expect("shared lock poisoned");
                    guard.total_runs += local_runs;
                    guard.passed += local_passed;
                    guard.failed += local_failed;
                    guard.total_ticks += local_ticks;
                    for (fail, scenario) in local_failures {
                        record_failure(&mut guard.clusters, fail, scenario);
                    }
                });
            }
        });

        let elapsed = t0.elapsed();
        let state = shared.into_inner().expect("shared lock poisoned");
        let secs = elapsed.as_secs_f64();
        let reliability_pct = if state.total_runs > 0 {
            (state.passed as f64 / state.total_runs as f64) * 100.0
        } else {
            100.0
        };
        let mut clusters: Vec<FailureCluster> = state.clusters.into_values().collect();
        clusters.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.signature.cmp(&b.signature)));

        LabReport {
            total_runs: state.total_runs,
            passed: state.passed,
            failed: state.failed,
            reliability_pct,
            total_ticks: state.total_ticks,
            elapsed_ms: secs * 1000.0,
            worker_threads: workers,
            aggregate_tps: if secs > 0.0 {
                state.total_ticks as f64 / secs
            } else {
                0.0
            },
            runs_per_sec: if secs > 0.0 {
                state.total_runs as f64 / secs
            } else {
                0.0
            },
            clusters,
        }
    }

    /// Deterministically replay a single saved [`Scenario`].
    pub fn replay<F>(scenario: &Scenario, checks: &CheckSet, make_sim: F) -> ReplayResult
    where
        F: FnOnce([i32; 3]) -> (Simulation, Bounds),
    {
        let t0 = Instant::now();
        let (mut sim, bounds) = make_sim(scenario.origin);
        if scenario.warmup_ticks > 0 {
            sim.run(scenario.warmup_ticks);
        }
        let baseline = Baseline::capture(&sim, bounds);
        let summary = execute_scenario(&mut sim, scenario);
        let failure = checks.verify(&sim, &baseline, &summary).err();
        ReplayResult {
            scenario: scenario.clone(),
            summary,
            failure,
            elapsed: t0.elapsed(),
        }
    }
}

fn record_failure(
    clusters: &mut BTreeMap<String, FailureCluster>,
    fail: CheckFailure,
    scenario: Scenario,
) {
    clusters
        .entry(fail.signature.clone())
        .and_modify(|c| c.count += 1)
        .or_insert_with(|| FailureCluster {
            kind: fail.kind,
            signature: fail.signature,
            count: 1,
            message: fail.message,
            first_scenario: scenario,
        });
}
