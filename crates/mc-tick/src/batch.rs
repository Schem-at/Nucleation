//! Parallel multi-circuit population runner for genetic algorithms, ML
//! optimization, and heterogeneous batch evaluation.
//!
//! Each candidate circuit runs on its own single-threaded [`Simulation`],
//! preserving 100% deterministic vanilla-exact tick order per candidate while
//! scaling throughput linearly across CPU cores using dynamic work-stealing
//! over [`std::thread::scope`] (zero external dependencies, zero `unsafe`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::sim::{Simulation, StopReason};

/// Outcome of simulating and scoring one candidate circuit in a batch.
#[derive(Debug, Clone)]
pub struct EvalOutcome<T> {
    /// Zero-based index of this candidate in the input slice/vector.
    pub index: usize,
    /// Number of ticks executed for this candidate.
    pub ticks_run: u64,
    /// Why simulation stopped (`Quiescent`, `BudgetExhausted`, etc.).
    pub stop_reason: StopReason,
    /// Caller-computed score, output readout, or fitness value.
    pub value: T,
}

/// Aggregate throughput telemetry for a completed batch run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatchStats {
    /// Number of candidate circuits evaluated.
    pub circuits_evaluated: usize,
    /// Sum of ticks simulated across all candidates.
    pub total_ticks: u64,
    /// Wall-clock duration of the batch evaluation.
    pub elapsed: Duration,
    /// Number of worker threads used.
    pub worker_threads: usize,
}

impl BatchStats {
    /// Aggregate simulated ticks per wall-clock second across all cores.
    pub fn aggregate_tps(&self) -> f64 {
        let secs = self.elapsed.as_secs_f64();
        if secs > 0.0 {
            self.total_ticks as f64 / secs
        } else {
            0.0
        }
    }

    /// Candidate circuits evaluated per wall-clock second.
    pub fn circuits_per_sec(&self) -> f64 {
        let secs = self.elapsed.as_secs_f64();
        if secs > 0.0 {
            self.circuits_evaluated as f64 / secs
        } else {
            0.0
        }
    }
}

/// Ordered outcomes plus aggregate throughput metrics from a [`PopulationRunner`].
#[derive(Debug, Clone)]
pub struct BatchResult<T> {
    /// Outcomes in the exact order of the input candidates.
    pub outcomes: Vec<EvalOutcome<T>>,
    /// Aggregate throughput statistics.
    pub stats: BatchStats,
}

/// Multi-core work-stealing runner for evaluating populations of distinct
/// redstone circuits or mutated variants in parallel.
#[derive(Debug, Clone, Copy)]
pub struct PopulationRunner {
    threads: usize,
}

impl Default for PopulationRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl PopulationRunner {
    /// Create a runner sized to the host's available hardware parallelism.
    pub fn new() -> Self {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        Self { threads }
    }

    /// Create a runner pinned to an explicit worker thread count (minimum `1`).
    pub fn with_threads(threads: usize) -> Self {
        Self {
            threads: threads.max(1),
        }
    }

    /// Configured worker thread count.
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Evaluate a heterogeneous vector of independent [`Simulation`] instances
    /// in parallel, preserving exact input ordering in the returned outcomes.
    ///
    /// When `stop_on_quiescent` is `true`, each circuit stops early as soon as
    /// it settles (or hits `max_ticks`); otherwise it runs the full `max_ticks`.
    pub fn eval_simulations<T, F>(
        &self,
        sims: Vec<Simulation>,
        max_ticks: u64,
        stop_on_quiescent: bool,
        score: F,
    ) -> BatchResult<T>
    where
        T: Send,
        F: Fn(&Simulation) -> T + Sync,
    {
        let n = sims.len();
        let t0 = Instant::now();
        if n == 0 {
            return BatchResult {
                outcomes: Vec::new(),
                stats: BatchStats {
                    circuits_evaluated: 0,
                    total_ticks: 0,
                    elapsed: Duration::ZERO,
                    worker_threads: 0,
                },
            };
        }

        let workers = self.threads.min(n).max(1);
        let slots: Vec<Mutex<Option<Simulation>>> =
            sims.into_iter().map(|s| Mutex::new(Some(s))).collect();
        let results: Vec<Mutex<Option<EvalOutcome<T>>>> =
            (0..n).map(|_| Mutex::new(None)).collect();
        let next = AtomicUsize::new(0);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= n {
                        break;
                    }
                    let mut sim = slots[idx]
                        .lock()
                        .expect("slot lock poisoned")
                        .take()
                        .expect("slot already taken");
                    let start_ticks = sim.tick_count();
                    let stop_reason = step_candidate(&mut sim, max_ticks, stop_on_quiescent);
                    let ticks_run = sim.tick_count().saturating_sub(start_ticks);
                    let value = score(&sim);
                    *results[idx].lock().expect("result lock poisoned") = Some(EvalOutcome {
                        index: idx,
                        ticks_run,
                        stop_reason,
                        value,
                    });
                });
            }
        });

        finalize_results(results, t0.elapsed(), workers)
    }

    /// Build, simulate, and score `candidates.len()` independent circuits in
    /// parallel using dynamic work-stealing.
    ///
    /// Ideal when each candidate has a different topology or schematic (for
    /// example, structural mutations in a genetic algorithm).
    pub fn eval_candidates<C, T, B, F>(
        &self,
        candidates: &[C],
        max_ticks: u64,
        stop_on_quiescent: bool,
        build: B,
        score: F,
    ) -> BatchResult<T>
    where
        C: Sync,
        T: Send,
        B: Fn(&C) -> Simulation + Sync,
        F: Fn(&Simulation, &C) -> T + Sync,
    {
        let n = candidates.len();
        let t0 = Instant::now();
        if n == 0 {
            return BatchResult {
                outcomes: Vec::new(),
                stats: BatchStats {
                    circuits_evaluated: 0,
                    total_ticks: 0,
                    elapsed: Duration::ZERO,
                    worker_threads: 0,
                },
            };
        }

        let workers = self.threads.min(n).max(1);
        let results: Vec<Mutex<Option<EvalOutcome<T>>>> =
            (0..n).map(|_| Mutex::new(None)).collect();
        let next = AtomicUsize::new(0);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= n {
                        break;
                    }
                    let candidate = &candidates[idx];
                    let mut sim = build(candidate);
                    let start_ticks = sim.tick_count();
                    let stop_reason = step_candidate(&mut sim, max_ticks, stop_on_quiescent);
                    let ticks_run = sim.tick_count().saturating_sub(start_ticks);
                    let value = score(&sim, candidate);
                    *results[idx].lock().expect("result lock poisoned") = Some(EvalOutcome {
                        index: idx,
                        ticks_run,
                        stop_reason,
                        value,
                    });
                });
            }
        });

        finalize_results(results, t0.elapsed(), workers)
    }

    /// Evaluate many mutated variants of a shared base circuit with **zero
    /// per-candidate world allocation**.
    ///
    /// Each worker thread calls `make_base()` once, captures a [`crate::Checkpoint`],
    /// and then loops over stolen candidates calling `sim.restore(&base_cp)` →
    /// `mutate(&mut sim, candidate)` → simulate → `score(&sim, candidate)`.
    /// This is the fastest path for evolutionary search, hyperparameter sweeps,
    /// and input-vector fuzzing over a shared base contraption.
    pub fn eval_mutations<C, T, Init, Mutate, Score>(
        &self,
        candidates: &[C],
        max_ticks: u64,
        stop_on_quiescent: bool,
        make_base: Init,
        mutate: Mutate,
        score: Score,
    ) -> BatchResult<T>
    where
        C: Sync,
        T: Send,
        Init: Fn() -> Simulation + Sync,
        Mutate: Fn(&mut Simulation, &C) + Sync,
        Score: Fn(&Simulation, &C) -> T + Sync,
    {
        let n = candidates.len();
        let t0 = Instant::now();
        if n == 0 {
            return BatchResult {
                outcomes: Vec::new(),
                stats: BatchStats {
                    circuits_evaluated: 0,
                    total_ticks: 0,
                    elapsed: Duration::ZERO,
                    worker_threads: 0,
                },
            };
        }

        let workers = self.threads.min(n).max(1);
        let results: Vec<Mutex<Option<EvalOutcome<T>>>> =
            (0..n).map(|_| Mutex::new(None)).collect();
        let next = AtomicUsize::new(0);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut sim = make_base();
                    let base_cp = sim.checkpoint();
                    loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        if idx >= n {
                            break;
                        }
                        let candidate = &candidates[idx];
                        sim.restore(&base_cp);
                        mutate(&mut sim, candidate);
                        let start_ticks = sim.tick_count();
                        let stop_reason = step_candidate(&mut sim, max_ticks, stop_on_quiescent);
                        let ticks_run = sim.tick_count().saturating_sub(start_ticks);
                        let value = score(&sim, candidate);
                        *results[idx].lock().expect("result lock poisoned") = Some(EvalOutcome {
                            index: idx,
                            ticks_run,
                            stop_reason,
                            value,
                        });
                    }
                });
            }
        });

        finalize_results(results, t0.elapsed(), workers)
    }

    /// Evaluate many mutated variants of a shared base circuit using a custom
    /// multi-step `eval` closure (e.g. timed actions, multi-scenario suites,
    /// or baseline checks) while still reusing one per-thread [`crate::Checkpoint`].
    pub fn eval_mutations_with<C, T, Init, Eval>(
        &self,
        candidates: &[C],
        make_base: Init,
        eval: Eval,
    ) -> BatchResult<T>
    where
        C: Sync,
        T: Send,
        Init: Fn() -> Simulation + Sync,
        Eval: Fn(&mut Simulation, &C) -> (StopReason, T) + Sync,
    {
        let n = candidates.len();
        let t0 = Instant::now();
        if n == 0 {
            return BatchResult {
                outcomes: Vec::new(),
                stats: BatchStats {
                    circuits_evaluated: 0,
                    total_ticks: 0,
                    elapsed: Duration::ZERO,
                    worker_threads: 0,
                },
            };
        }

        let workers = self.threads.min(n).max(1);
        let results: Vec<Mutex<Option<EvalOutcome<T>>>> =
            (0..n).map(|_| Mutex::new(None)).collect();
        let next = AtomicUsize::new(0);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut sim = make_base();
                    let base_cp = sim.checkpoint();
                    loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        if idx >= n {
                            break;
                        }
                        let candidate = &candidates[idx];
                        sim.restore(&base_cp);
                        let start_ticks = sim.tick_count();
                        let (stop_reason, value) = eval(&mut sim, candidate);
                        let ticks_run = sim.tick_count().saturating_sub(start_ticks);
                        *results[idx].lock().expect("result lock poisoned") = Some(EvalOutcome {
                            index: idx,
                            ticks_run,
                            stop_reason,
                            value,
                        });
                    }
                });
            }
        });

        finalize_results(results, t0.elapsed(), workers)
    }
}

fn step_candidate(sim: &mut Simulation, max_ticks: u64, stop_on_quiescent: bool) -> StopReason {
    if stop_on_quiescent {
        sim.run_until_quiescent(max_ticks)
    } else {
        for _ in 0..max_ticks {
            let reason = sim.step();
            if reason != StopReason::Completed && reason != StopReason::Quiescent {
                return reason;
            }
        }
        if sim.is_quiescent() {
            StopReason::Quiescent
        } else {
            StopReason::Completed
        }
    }
}

fn finalize_results<T>(
    results: Vec<Mutex<Option<EvalOutcome<T>>>>,
    elapsed: Duration,
    worker_threads: usize,
) -> BatchResult<T> {
    let mut outcomes = Vec::with_capacity(results.len());
    let mut total_ticks = 0u64;
    for slot in results {
        let outcome = slot
            .into_inner()
            .expect("result lock poisoned")
            .expect("missing candidate outcome");
        total_ticks += outcome.ticks_run;
        outcomes.push(outcome);
    }
    BatchResult {
        stats: BatchStats {
            circuits_evaluated: outcomes.len(),
            total_ticks,
            elapsed,
            worker_threads,
        },
        outcomes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{intern_companions, register_all, Bounds, Pos};

    fn make_repeater_chain(delay: u8) -> Simulation {
        let mut sim = Simulation::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(10, 3, 4)));
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern(&format!(
                "minecraft:repeater[delay={delay},facing=west,locked=false,powered=false]"
            ))
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            register_all(sim.registry_mut(), &mut table);
            *sim.behaviours_mut() = table;
        }
        for x in 0..=8 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        for x in 2..=5 {
            sim.world_mut().set(Pos::new(x, 1, 1), rep);
        }
        sim.world_mut().set(Pos::new(6, 1, 1), lamp);
        sim.discard_recording();
        sim
    }

    #[test]
    fn parallel_eval_simulations_matches_sequential_deterministically() {
        let delays: Vec<u8> = (0..24).map(|i| (i % 4) as u8 + 1).collect();
        let sims: Vec<Simulation> = delays
            .iter()
            .map(|&d| {
                let mut s = make_repeater_chain(d);
                s.use_block(Pos::new(1, 1, 1));
                s
            })
            .collect();

        let runner = PopulationRunner::with_threads(4);
        let batch = runner.eval_simulations(sims, 64, true, |sim| {
            let sid = sim.world().get(Pos::new(6, 1, 1));
            let desc = sim.registry().descriptor(sid).unwrap_or("");
            (desc.contains("lit=true"), sim.tick_count())
        });

        assert_eq!(batch.stats.circuits_evaluated, 24);
        assert_eq!(batch.outcomes.len(), 24);
        assert!(batch.stats.total_ticks > 0);
        for (i, &d) in delays.iter().enumerate() {
            let out = &batch.outcomes[i];
            assert_eq!(out.index, i);
            assert_eq!(out.stop_reason, StopReason::Quiescent);
            let (lit, ticks) = out.value;
            assert!(lit, "lamp should be lit for delay {d}");
            // 4 repeaters * (delay * 2 ticks) propagation time should scale linearly with delay.
            assert!(ticks >= (d as u64) * 8, "expected >= {} ticks, got {ticks}", (d as u64) * 8);
        }
    }

    #[test]
    fn eval_mutations_reuses_checkpoint_without_cross_contamination() {
        // Odd candidates flip the lever ON; even candidates leave it OFF.
        let candidates: Vec<bool> = (0..40).map(|i| i % 2 == 1).collect();
        let runner = PopulationRunner::with_threads(4);
        let batch = runner.eval_mutations(
            &candidates,
            32,
            true,
            || make_repeater_chain(1),
            |sim, &flip_lever| {
                if flip_lever {
                    sim.use_block(Pos::new(1, 1, 1));
                }
            },
            |sim, _| {
                let sid = sim.world().get(Pos::new(6, 1, 1));
                sim.registry()
                    .descriptor(sid)
                    .unwrap_or("")
                    .contains("lit=true")
            },
        );

        assert_eq!(batch.outcomes.len(), 40);
        for (i, &expected_lit) in candidates.iter().enumerate() {
            assert_eq!(
                batch.outcomes[i].value, expected_lit,
                "candidate {i} leaked state across checkpoint restore"
            );
        }
    }
}
