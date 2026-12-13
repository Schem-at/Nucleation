//! Measure combinational pin delays on the physical build with mc-tick.
//!
//! The caller chooses the transitions. An unobserved delay can mean the
//! stimulus never sensitized a path. It says nothing about independence.
//! Output probes read Boolean dust power immediately after the lever actions
//! and after each game tick. Pulses wholly inside a tick can go undetected.

use crate::{
    verify::{simulate, Sim},
    Compiled, Value,
};
use mc_tick::StopReason;
use std::collections::BTreeMap;

/// Observed delays in game ticks from the input action to the final output edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DelayRange {
    /// Smallest observed delay.
    pub min_gt: u64,
    /// Largest observed delay.
    pub max_gt: u64,
    /// Number of transitions with this output edge.
    pub samples: usize,
}

impl DelayRange {
    fn record(range: &mut Option<Self>, gt: u64) {
        let r = range.get_or_insert(Self {
            min_gt: gt,
            max_gt: gt,
            samples: 0,
        });
        r.min_gt = r.min_gt.min(gt);
        r.max_gt = r.max_gt.max(gt);
        r.samples += 1;
    }
}

/// Measurements for a single input and output pair.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArcTiming {
    /// Number of trials observing this physical output when just this input
    /// changed. Includes trials where the output stayed fixed.
    pub trials: usize,
    /// Output went from low to high. None if no such edge was observed.
    pub rise: Option<DelayRange>,
    /// Output went from high to low. None if no such edge was observed.
    pub fall: Option<DelayRange>,
    /// Trials with more than one observed change on this output.
    pub glitches: usize,
}

/// Observations for the supplied transitions in execution order.
/// Times exclude initial placement and preparation of the starting vectors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Keys are original BLIF (input, output) names, including unobserved pairs.
    pub arcs: BTreeMap<(String, String), ArcTiming>,
    /// Number of measured transitions.
    pub transitions: usize,
    /// Trials changing more than one input, excluded from individual arcs.
    pub multi_input_transitions: usize,
    /// Latest observed output edge, including the end of a pulse.
    pub max_delay_gt: Option<u64>,
    /// Longest time to whole-circuit quiescence, including internal activity.
    pub max_settle_gt: u64,
    /// Number of (transition, output) pairs with multiple observed edges.
    pub glitches: usize,
}

/// Measure (from, to) input words. Bit i corresponds to `cell.inputs[i]`.
/// See [`characterize_bits`] for the drive protocol, errors and wider inputs.
///
/// ```
/// use nucleation_hdl::{compile_blif, characterize::characterize};
/// let cell = compile_blif(".inputs x y\n.outputs z\n.names x y z\n11 1\n", "and")?;
/// let report = characterize(&cell, &[(2, 3), (3, 2)], 100)?;
/// let arc = &report.arcs[&("x".into(), "z".into())];
/// assert!(arc.rise.is_some() && arc.fall.is_some());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn characterize(
    cell: &Compiled,
    transitions: &[(u64, u64)],
    cap_gt: u64,
) -> Result<Report, String> {
    let n = cell.inputs.len();
    if n > 64 {
        return Err("more than 64 inputs, use characterize_bits".into());
    }
    if n < 64 && transitions.iter().any(|&(a, b)| (a | b) >> n != 0) {
        return Err(format!("stimulus exceeds the {n}-bit input width"));
    }
    let bits = |word: u64| (0..n).map(|i| ((word >> i) & 1) as u8).collect::<Vec<_>>();
    run(
        cell,
        transitions.iter().map(|&(a, b)| (bits(a), bits(b))),
        cap_gt,
    )
}

/// Measure pairs of input bit vectors in `cell.inputs` order. For each pair
/// the harness drives the first vector, waits until quiet and checks the
/// initial outputs. Then it flips all changed levers in input order without
/// advancing time and checks the final outputs after the build settles.
/// Multi-input trials contribute only to report-wide metrics. The simulator
/// retains history between trials, including the torch burnout window.
///
/// The tick cap applies separately to placement, each preparation, and each
/// measured transition. Invalid stimuli, clocked circuits, timeouts, missing
/// physical probes and mismatches with the reference model return errors.
/// Constant outputs have no physical probe and stay unobserved.
pub fn characterize_bits<B: AsRef<[u8]>>(
    cell: &Compiled,
    transitions: &[(B, B)],
    cap_gt: u64,
) -> Result<Report, String> {
    run(
        cell,
        transitions.iter().map(|(a, b)| (a.as_ref(), b.as_ref())),
        cap_gt,
    )
}

struct Probe<'a> {
    index: usize,
    name: &'a str,
    vid: &'a str,
    pos: (i32, i32, i32),
    sample: Sample,
}

#[derive(Default)]
struct Sample {
    value: bool,
    edges: usize,
    last_gt: Option<u64>,
}

fn run<B: AsRef<[u8]>>(
    cell: &Compiled,
    trials: impl Iterator<Item = (B, B)>,
    cap_gt: u64,
) -> Result<Report, String> {
    if cell.clock.is_some() || !cell.latches.is_empty() {
        return Err("characterization requires a combinational cell".into());
    }
    if cell.inputs != cell.comp.pis
        || cell.inputs.len() != cell.levers.len()
        || cell
            .inputs
            .iter()
            .zip(&cell.levers)
            .any(|(input, (rail, _))| cell.comp.rail_of(input) != *rail)
    {
        return Err("inconsistent input and lever metadata".into());
    }
    let mut sim = simulate(&cell.build, cap_gt)?;
    sim.sim.discard_recording();
    if !sim.sim.is_quiescent() {
        return Err(format!(
            "placement failed to settle within {cap_gt} game ticks"
        ));
    }
    let mut probes = Vec::new();
    for (index, (name, v)) in cell.outputs.iter().enumerate() {
        if let Value::Vid(vid) = v {
            let &pos = cell
                .probes
                .get(vid)
                .ok_or_else(|| format!("missing probe for {name}"))?;
            probes.push(Probe {
                index,
                name,
                vid,
                pos,
                sample: Sample::default(),
            });
        }
    }
    // Use indices throughout the sweep. Allocate each pair of names once
    // when serializing the measurement matrix into the public result.
    let mut arcs = vec![vec![ArcTiming::default(); cell.outputs.len()]; cell.inputs.len()];
    let mut report = Report::default();
    for (i, (from, to)) in trials.enumerate() {
        let (from, to) = (from.as_ref(), to.as_ref());
        if from.len() != cell.inputs.len()
            || to.len() != cell.inputs.len()
            || from.iter().chain(to).any(|&v| v > 1)
            || from == to
        {
            return Err(format!(
                "transition {i} requires two different binary input vectors of width {}",
                cell.inputs.len()
            ));
        }
        let gt = measure(&mut sim, cell, &mut probes, from, to, cap_gt)
            .map_err(|e| format!("transition {i} {e}"))?;
        report.transitions += 1;
        report.max_settle_gt = report.max_settle_gt.max(gt);
        let mut changes = from.iter().zip(to).enumerate().filter(|(_, (a, b))| a != b);
        let (input, _) = changes.next().unwrap(); // from != to
        let multi = changes.next().is_some();
        report.multi_input_transitions += usize::from(multi);
        for probe in &probes {
            let obs = &probe.sample;
            let glitch = usize::from(obs.edges > 1);
            report.glitches += glitch;
            report.max_delay_gt = report.max_delay_gt.max(obs.last_gt);
            if !multi {
                let arc = &mut arcs[input][probe.index];
                arc.trials += 1;
                arc.glitches += glitch;
                // An even number of edges means a pulse returned to its
                // initial value, so it cannot establish a rise/fall delay.
                if obs.edges % 2 == 1 {
                    let range = if obs.value {
                        &mut arc.rise
                    } else {
                        &mut arc.fall
                    };
                    DelayRange::record(range, obs.last_gt.unwrap());
                }
            }
        }
    }
    if report.transitions == 0 {
        return Err("at least one input transition is required".into());
    }
    for (input, row) in cell.inputs.iter().zip(arcs) {
        for ((output, _), arc) in cell.outputs.iter().zip(row) {
            report.arcs.insert((input.clone(), output.clone()), arc);
        }
    }
    Ok(report)
}

fn measure(
    sim: &mut Sim,
    cell: &Compiled,
    probes: &mut [Probe<'_>],
    from: &[u8],
    to: &[u8],
    cap_gt: u64,
) -> Result<u64, String> {
    drive(sim, cell, from)?;
    let reason = sim.sim.run_until_quiescent(cap_gt);
    if reason != StopReason::Quiescent {
        return Err(format!(
            "preparation failed with a budget of {cap_gt} game ticks ({reason:?})"
        ));
    }
    let start = cell.eval(from);
    for p in probes.iter_mut() {
        let value = read(sim, p.pos, p.name)?;
        if start.get(p.vid) != Some(&u8::from(value)) {
            return Err(format!("initial output {} disagrees with model", p.name));
        }
        p.sample = Sample {
            value,
            ..Sample::default()
        };
    }

    drive(sim, cell, to)?;
    let mut gt = 0;
    loop {
        for p in probes.iter_mut() {
            let value = read(sim, p.pos, p.name)?;
            if p.sample.value != value {
                p.sample.value = value;
                p.sample.edges += 1;
                p.sample.last_gt = Some(gt);
            }
        }
        if sim.sim.is_quiescent() {
            break;
        }
        if gt == cap_gt {
            return Err(format!("failed to settle within {cap_gt} game ticks"));
        }
        let reason = sim.sim.step();
        if reason != StopReason::Completed {
            return Err(format!("simulation failed ({reason:?})"));
        }
        gt += 1;
    }

    let end = cell.eval(to);
    for p in probes {
        if end.get(p.vid) != Some(&u8::from(p.sample.value)) {
            return Err(format!("final output {} disagrees with model", p.name));
        }
    }
    Ok(gt)
}

fn read(sim: &Sim, (x, y, z): (i32, i32, i32), name: &str) -> Result<bool, String> {
    match sim.power(x, y, z) {
        -1 => Err(format!("missing dust at output probe {name}")),
        power => Ok(power != 0),
    }
}

fn drive(sim: &mut Sim, cell: &Compiled, bits: &[u8]) -> Result<(), String> {
    for ((rail, (x, y, z)), &bit) in cell.levers.iter().zip(bits) {
        let target = bit != 0;
        if sim.powered(*x, *y, *z) != Some(target) {
            sim.use_block(*x, *y, *z);
            if sim.powered(*x, *y, *z) != Some(target) {
                return Err(format!("cannot drive lever {rail}"));
            }
        }
    }
    Ok(())
}
