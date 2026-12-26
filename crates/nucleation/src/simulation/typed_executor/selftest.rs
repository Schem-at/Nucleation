//! Runs the tests and benchmarks a schematic carries in its Insign books.
//!
//! [`InsignCircuit`] reads the annotations, [`run_suite`] proves them on the
//! vanilla-accurate engine, [`bench_circuit`] measures the declared load. The
//! vocabulary is documented in [`crate::io_contract::suite`].

use super::{BackendCircuitExecutor, InsignCircuit, Value};
use crate::io_contract::suite::{BenchProfile, PortValues, TestStep, UnitTest, DEFAULT_BUDGET};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// What one step did.
#[derive(Debug, Clone, Serialize)]
pub struct StepReport {
    /// The step's own name, if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Ticks from the stimulus to the last output change.
    pub settle_ticks: u32,
    /// Ticks simulated.
    pub ticks: u32,
    /// Largest arrival spread within one output word.
    pub skew: u32,
    pub outputs: BTreeMap<String, serde_json::Value>,
    /// Everything that did not hold. Empty means the step passed.
    pub failures: Vec<String>,
}

/// Outcome of one embedded test.
#[derive(Debug, Clone, Serialize)]
pub struct TestReport {
    pub name: String,
    pub passed: bool,
    pub steps: Vec<StepReport>,
}

impl TestReport {
    /// Slowest step, in ticks to the last output change.
    pub fn worst_settle(&self) -> u32 {
        self.steps.iter().map(|s| s.settle_ticks).max().unwrap_or(0)
    }

    /// Every failure, prefixed with the step it happened in.
    pub fn failures(&self) -> Vec<String> {
        let label = |(i, step): (usize, &StepReport)| {
            let at = match &step.note {
                Some(note) => format!("{note} (step {i})"),
                None => format!("step {i}"),
            };
            step.failures
                .iter()
                .map(|f| format!("{at}: {f}"))
                .collect::<Vec<_>>()
        };
        self.steps.iter().enumerate().flat_map(label).collect()
    }
}

/// Outcome of every test a circuit carries.
#[derive(Debug, Clone, Serialize)]
pub struct SuiteReport {
    pub circuit: String,
    pub tests: Vec<TestReport>,
}

impl SuiteReport {
    /// Report for a circuit that failed before any test could run.
    pub fn unrunnable(circuit: &str, error: String) -> Self {
        let step = StepReport {
            note: None,
            settle_ticks: 0,
            ticks: 0,
            skew: 0,
            outputs: BTreeMap::new(),
            failures: vec![error],
        };
        SuiteReport {
            circuit: circuit.to_string(),
            tests: vec![TestReport {
                name: "load".to_string(),
                passed: false,
                steps: vec![step],
            }],
        }
    }

    /// True only when there was something to prove and all of it held.
    pub fn passed(&self) -> bool {
        !self.tests.is_empty() && self.tests.iter().all(|t| t.passed)
    }
}

/// Convert named JSON values to the types of the executor's input ports.
pub fn typed_inputs(
    executor: &BackendCircuitExecutor,
    values: &PortValues,
) -> Result<HashMap<String, Value>, String> {
    values
        .iter()
        .map(|(name, json)| {
            let port = executor
                .inputs()
                .get(name)
                .ok_or_else(|| format!("Unknown input: {name}"))?;
            let value = port
                .io_type
                .value_from_json(json)
                .map_err(|e| format!("input `{name}`: {e}"))?;
            Ok((name.clone(), value))
        })
        .collect()
}

/// An output word as an integer: bits for binary ports, strength for analog.
fn word_value(executor: &BackendCircuitExecutor, name: &str, word: &[u8]) -> Result<u64, String> {
    executor.outputs()[name]
        .decode(word)?
        .to_json()
        .as_u64()
        .or(Some(u64::from(word.iter().any(|&w| w > 0))))
        .ok_or_else(|| format!("{name} is not an integer"))
}

fn pulse_levels(step: &TestStep, level: bool) -> PortValues {
    step.pulse
        .keys()
        .map(|name| (name.clone(), level.into()))
        .collect()
}

/// Apply one step to the running world, without resetting it, and check every
/// claim it makes.
pub fn run_step(
    executor: &mut BackendCircuitExecutor,
    step: &TestStep,
) -> Result<StepReport, String> {
    let index = |name: &String| {
        executor
            .outputs()
            .keys()
            .position(|k| k == name)
            .ok_or_else(|| format!("Unknown output: {name}"))
    };
    let mut watched: BTreeMap<String, (usize, Vec<u64>)> = BTreeMap::new();
    for name in step
        .edges
        .keys()
        .chain(step.period.keys())
        .chain(step.wave.keys())
    {
        watched.insert(name.clone(), (index(name)?, Vec::new()));
    }

    // Levels first, then the rising edge of any pulse, all between two ticks.
    let mut stimulus = typed_inputs(executor, &step.drive)?;
    stimulus.extend(typed_inputs(executor, &pulse_levels(step, true))?);
    let release = typed_inputs(executor, &pulse_levels(step, false))?;
    let budget = step.wait.or(step.within).unwrap_or(DEFAULT_BUDGET);

    let mut tracer = executor.tracer()?;
    let record = |tracer: &super::backend::Tracer,
                  executor: &BackendCircuitExecutor,
                  watched: &mut BTreeMap<String, (usize, Vec<u64>)>| {
        for (name, (at, samples)) in watched.iter_mut() {
            samples.push(word_value(executor, name, &tracer.words[*at])?);
        }
        Ok::<_, String>(())
    };
    record(&tracer, executor, &mut watched)?;
    executor.set_inputs(&stimulus)?;
    tracer.sample(executor)?;
    let last_release = step.pulse.values().copied().max().unwrap_or(0);
    loop {
        for (name, value) in &release {
            if step.pulse[name] == tracer.ticks {
                executor.set_input(name, value)?;
                tracer.sample(executor)?;
            }
        }
        let quiet = step.wait.is_none()
            && tracer.ticks >= last_release
            && executor.backend_mut().is_quiescent() == Some(true);
        if quiet || tracer.ticks >= budget.max(last_release) {
            break;
        }
        tracer.step(executor)?;
        record(&tracer, executor, &mut watched)?;
    }
    let trace = tracer.finish(executor)?;

    let mut failures = Vec::new();
    if step.wait.is_none() && !trace.quiescent {
        failures.push(format!("still active after {budget} ticks"));
    }
    for (name, expected) in &step.expect {
        let port = executor
            .outputs()
            .get(name)
            .ok_or_else(|| format!("Unknown output: {name}"))?;
        // Compare wires, so 5 and "0b101" are the same expectation.
        let want = port
            .io_type
            .value_from_json(expected)
            .and_then(|v| port.encode(&v))
            .map_err(|e| format!("expected `{name}`: {e}"))?;
        let got = &trace.outputs[name];
        if port.encode(got)? != want {
            failures.push(format!(
                "{name}: expected {expected}, got {}",
                got.to_json()
            ));
        }
    }
    if let Some(window) = step.settle.filter(|w| !w.contains(trace.settle_ticks)) {
        failures.push(format!(
            "settled in {} ticks, expected {window}",
            trace.settle_ticks
        ));
    }
    let rising = |name: &String| -> Vec<usize> {
        let samples = &watched[name].1;
        (1..samples.len())
            .filter(|&t| samples[t - 1] == 0 && samples[t] != 0)
            .collect()
    };
    for (name, &want) in &step.edges {
        let got = rising(name).len();
        if got != want as usize {
            failures.push(format!("{name}: expected {want} rising edges, got {got}"));
        }
    }
    for (name, &want) in &step.period {
        let edges = rising(name);
        let gaps: Vec<usize> = edges.windows(2).map(|w| w[1] - w[0]).collect();
        if gaps.is_empty() || gaps.iter().any(|&g| g != want as usize) {
            failures.push(format!("{name}: expected period {want}, got gaps {gaps:?}"));
        }
    }
    for (name, want) in &step.wave {
        let got: String = watched[name].1[1..]
            .iter()
            .map(|&v| char::from_digit(v as u32, 16).unwrap_or('?'))
            .collect();
        if !got.starts_with(want.as_str()) {
            failures.push(format!("{name}: expected wave {want}, got {got}"));
        }
    }

    Ok(StepReport {
        note: step.note.clone(),
        settle_ticks: trace.settle_ticks,
        ticks: trace.ticks,
        skew: trace.timing.values().map(|t| t.skew).max().unwrap_or(0),
        outputs: trace
            .outputs
            .iter()
            .map(|(name, v)| (name.clone(), v.to_json()))
            .collect(),
        failures,
    })
}

/// Run one test from the saved state of the build.
///
/// `Err` means the test could not run (unknown port, value out of range,
/// engine refusal); a claim that does not hold is a failed report.
pub fn run_test(
    executor: &mut BackendCircuitExecutor,
    test: &UnitTest,
) -> Result<TestReport, String> {
    executor.reset()?;
    let steps = test
        .steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            run_step(executor, step).map_err(|e| format!("{} step {i}: {e}", test.name))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(TestReport {
        name: test.name.clone(),
        passed: steps.iter().all(|s| s.failures.is_empty()),
        steps,
    })
}

/// Run every test the circuit carries.
pub fn run_suite(circuit: &InsignCircuit) -> Result<SuiteReport, String> {
    let mut executor = BackendCircuitExecutor::for_insign(circuit)?;
    Ok(SuiteReport {
        circuit: circuit.name().to_string(),
        tests: circuit
            .suite
            .tests
            .iter()
            .map(|test| run_test(&mut executor, test))
            .collect::<Result<_, _>>()?,
    })
}

/// How long to measure.
#[derive(Debug, Clone)]
pub struct BenchOptions {
    /// Timed samples; the report gives their median and quartiles.
    pub samples: usize,
    /// Minimum measured time per sample. Short horizons repeat until reached.
    pub min_sample: Duration,
}

impl Default for BenchOptions {
    fn default() -> Self {
        BenchOptions {
            samples: 11,
            min_sample: Duration::from_millis(40),
        }
    }
}

/// Quartiles of repeated measurements.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Quartiles {
    pub q1: f64,
    pub median: f64,
    pub q3: f64,
}

impl Quartiles {
    /// Linear interpolation between ranks. `None` for an empty list.
    pub fn of(values: &[f64]) -> Option<Self> {
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        let last = sorted.len().checked_sub(1)?;
        let at = |fraction: f64| {
            let rank = fraction * last as f64;
            let (low, high) = (sorted[rank.floor() as usize], sorted[rank.ceil() as usize]);
            low + (high - low) * rank.fract()
        };
        Some(Quartiles {
            q1: at(0.25),
            median: at(0.5),
            q3: at(0.75),
        })
    }

    /// Interquartile range as a share of the median: the spread of the middle
    /// half of the samples, which a single disturbed sample cannot move.
    pub fn relative_iqr(&self) -> f64 {
        (self.q3 - self.q1) / self.median
    }
}

/// Measured speed of one circuit.
#[derive(Debug, Clone, Serialize)]
pub struct BenchReport {
    pub circuit: String,
    pub workload: String,
    pub blocks: usize,
    /// Build the simulation from the parsed schematic.
    pub load_ms: f64,
    /// Timed samples behind each rate.
    pub samples: usize,
    /// Simulated game ticks per wall second.
    pub ticks_per_sec: Quartiles,
    /// `ticks_per_sec` interquartile range over its median.
    pub iqr: f64,
    /// Typed calls per second, when the load is made of calls.
    pub calls_per_sec: Option<Quartiles>,
    /// Wall latency of one typed call: drive, settle, read.
    pub call_us_p50: Option<f64>,
    pub call_us_p95: Option<f64>,
    /// Worst settle time over the load, in game ticks.
    pub settle_ticks: Option<u32>,
}

/// One precomputed call: typed once, outside the timer.
struct Call {
    drive: HashMap<String, Value>,
    pulse: Vec<(u32, HashMap<String, Value>)>,
    wait: Option<u32>,
    budget: u32,
    expect: Vec<(String, Vec<u8>)>,
}

fn prepare(executor: &BackendCircuitExecutor, step: &TestStep) -> Result<Call, String> {
    let mut drive = typed_inputs(executor, &step.drive)?;
    drive.extend(typed_inputs(executor, &pulse_levels(step, true))?);
    let mut pulse: Vec<(u32, HashMap<String, Value>)> = Vec::new();
    for (name, value) in typed_inputs(executor, &pulse_levels(step, false))? {
        pulse.push((step.pulse[&name], HashMap::from([(name, value)])));
    }
    pulse.sort_by_key(|(at, _)| *at);
    let expect = step
        .expect
        .iter()
        .map(|(name, json)| {
            let port = executor
                .outputs()
                .get(name)
                .ok_or_else(|| format!("Unknown output: {name}"))?;
            let wires = port.encode(&port.io_type.value_from_json(json)?)?;
            Ok((name.clone(), wires))
        })
        .collect::<Result<_, String>>()?;
    Ok(Call {
        drive,
        pulse,
        wait: step.wait,
        budget: step.wait.or(step.within).unwrap_or(DEFAULT_BUDGET),
        expect,
    })
}

fn call(
    executor: &mut BackendCircuitExecutor,
    call: &Call,
) -> Result<BTreeMap<String, Value>, String> {
    executor.set_inputs(&call.drive)?;
    let mut ticks = 0;
    for (at, release) in &call.pulse {
        executor.advance(at - ticks)?;
        ticks = *at;
        executor.set_inputs(release)?;
    }
    let left = call.budget.saturating_sub(ticks);
    if call.wait.is_some() {
        executor.advance(left)?;
    } else {
        executor.settle(left);
    }
    executor.read_outputs()
}

/// Measure the load the circuit declares in `bench.*`.
///
/// With a `stimulus`, its steps are replayed as typed calls and every answer is
/// checked, outside the timer. Without one, `drive` is applied and the circuit
/// runs freely for `horizon` ticks.
pub fn bench_circuit(
    circuit: &InsignCircuit,
    options: &BenchOptions,
) -> Result<BenchReport, String> {
    let profile: &BenchProfile = circuit
        .suite
        .bench
        .as_ref()
        .ok_or("no bench.* profile in this schematic")?;
    let started = Instant::now();
    let mut executor = BackendCircuitExecutor::for_insign(circuit)?;
    let load_ms = started.elapsed().as_secs_f64() * 1e3;

    let mut rates = Vec::new();
    let mut latencies = Vec::new();
    let mut calls_per_sec = Vec::new();
    let mut settle_ticks = None;
    let samples = options.samples.max(1);

    if let Some(name) = &profile.stimulus {
        let test = circuit
            .suite
            .test(name)
            .ok_or_else(|| format!("no test named '{name}'"))?;
        settle_ticks = Some(run_test(&mut executor, test)?.worst_settle());
        let calls = test
            .steps
            .iter()
            .map(|step| prepare(&executor, step))
            .collect::<Result<Vec<_>, _>>()?;
        // The first sample warms the engine's plan caches and is dropped.
        for sample in 0..=samples {
            let (mut busy, mut ticks, mut done) = (Duration::ZERO, 0, 0u32);
            while ticks < profile.horizon || busy < options.min_sample {
                // Each pass starts from the saved state, like the test did.
                executor.reset()?;
                let tick_count = |executor: &mut BackendCircuitExecutor| {
                    executor.backend_mut().tick_count().unwrap_or(0)
                };
                let before = tick_count(&mut executor);
                for (i, prepared) in calls.iter().enumerate() {
                    let start = Instant::now();
                    let outputs = call(&mut executor, prepared)?;
                    let took = start.elapsed();
                    busy += took;
                    done += 1;
                    if sample > 0 {
                        latencies.push(took.as_secs_f64() * 1e6);
                    }
                    for (name, wires) in &prepared.expect {
                        if executor.outputs()[name].encode(&outputs[name])? != *wires {
                            return Err(format!("wrong {name} in measured call {i}"));
                        }
                    }
                }
                let passed = tick_count(&mut executor) - before;
                if passed == 0 {
                    return Err("the stimulus simulates no ticks".to_string());
                }
                ticks += passed;
            }
            if sample > 0 {
                rates.push(ticks as f64 / busy.as_secs_f64());
                calls_per_sec.push(f64::from(done) / busy.as_secs_f64());
            }
        }
    } else {
        let drive = typed_inputs(&executor, &profile.drive)?;
        let chunk = u32::try_from(profile.horizon).map_err(|_| "bench.horizon is too large")?;
        executor.set_inputs(&drive)?;
        executor.advance(chunk)?;
        for _ in 0..samples {
            let (mut busy, mut ticks) = (Duration::ZERO, 0u64);
            while busy < options.min_sample {
                let start = Instant::now();
                executor.advance(chunk)?;
                busy += start.elapsed();
                ticks += u64::from(chunk);
            }
            rates.push(ticks as f64 / busy.as_secs_f64());
        }
        if executor.backend_mut().is_quiescent() == Some(true) {
            return Err("the free-running load stopped by itself".to_string());
        }
    }

    latencies.sort_by(f64::total_cmp);
    let ticks_per_sec = Quartiles::of(&rates).ok_or("no samples")?;
    let air = |name: &str| crate::universal_schematic::is_air(name);
    Ok(BenchReport {
        circuit: circuit.name().to_string(),
        workload: profile.workload.to_string(),
        blocks: circuit
            .machine
            .iter_blocks()
            .filter(|(_, b)| !air(&b.name))
            .count(),
        load_ms,
        samples,
        ticks_per_sec,
        iqr: ticks_per_sec.relative_iqr(),
        calls_per_sec: Quartiles::of(&calls_per_sec),
        call_us_p50: latencies.get(latencies.len() / 2).copied(),
        call_us_p95: latencies.get(latencies.len() * 95 / 100).copied(),
        settle_ticks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quartiles_interpolate_and_ignore_an_outlier() {
        let q = Quartiles::of(&[5.0, 1.0, 3.0, 2.0, 4.0]).unwrap();
        assert_eq!((q.q1, q.median, q.q3), (2.0, 3.0, 4.0));
        let even = Quartiles::of(&[1.0, 2.0, 3.0, 4.0]).unwrap();
        assert_eq!((even.q1, even.median, even.q3), (1.75, 2.5, 3.25));
        // One stalled sample leaves the middle half alone.
        let stalled = Quartiles::of(&[1.0, 100.0, 100.0, 100.0, 100.0]).unwrap();
        assert_eq!(stalled.relative_iqr(), 0.0);
        assert_eq!(Quartiles::of(&[]), None);
    }
}
