//! Composable perturbation generators (sweeps) for fuzzing and stress testing.
//!
//! A [`Perturbation`] modifies a base [`Scenario`] along one or more axes
//! (RNG seed, world origin, or input timing) and can be combined with
//! [`cartesian_product`] to explore multi-axis failure spaces cleanly.

use crate::scenario::{Action, Scenario, TimedAction};

/// One candidate perturbation applied to a base [`Scenario`].
#[derive(Debug, Clone, PartialEq)]
pub struct Perturbation {
    /// Human-readable label (e.g. `seed=418923`, `origin=(3,0,-2)`, `spam+5t`).
    pub label: String,
    /// Optional RNG seed override.
    pub rng_seed: Option<i64>,
    /// Optional world origin override (for locationality sweeps).
    pub origin: Option<[i32; 3]>,
    /// Optional complete replacement of `scenario.actions`.
    pub override_actions: Option<Vec<TimedAction>>,
    /// Additional actions appended to `scenario.actions`.
    pub extra_actions: Vec<TimedAction>,
}

impl Perturbation {
    /// Create a seed-only perturbation.
    pub fn seed(seed: i64) -> Self {
        Self {
            label: format!("seed={seed}"),
            rng_seed: Some(seed),
            origin: None,
            override_actions: None,
            extra_actions: Vec::new(),
        }
    }

    /// Create an origin-only perturbation (locationality check).
    pub fn origin(origin: [i32; 3]) -> Self {
        Self {
            label: format!("origin=({},{},{})", origin[0], origin[1], origin[2]),
            rng_seed: None,
            origin: Some(origin),
            override_actions: None,
            extra_actions: Vec::new(),
        }
    }

    /// Apply this perturbation onto a base [`Scenario`], returning the concrete
    /// reproducible [`Scenario`] for this candidate.
    pub fn apply(&self, base: &Scenario) -> Scenario {
        let mut out = base.clone();
        if let Some(seed) = self.rng_seed {
            out.rng_seed = Some(seed);
        }
        if let Some(origin) = self.origin {
            out.origin = origin;
        }
        if let Some(ref actions) = self.override_actions {
            out.actions = actions.clone();
        }
        if !self.extra_actions.is_empty() {
            out.actions.extend(self.extra_actions.iter().cloned());
        }
        out.label = Some(self.label.clone());
        out
    }

    /// Combine two perturbations (fields in `other` override or extend `self`).
    pub fn combine(&self, other: &Perturbation) -> Perturbation {
        let mut extra = self.extra_actions.clone();
        extra.extend(other.extra_actions.iter().cloned());
        Perturbation {
            label: format!("{} {}", self.label, other.label),
            rng_seed: other.rng_seed.or(self.rng_seed),
            origin: other.origin.or(self.origin),
            override_actions: other
                .override_actions
                .clone()
                .or_else(|| self.override_actions.clone()),
            extra_actions: extra,
        }
    }
}

/// Generate `count` consecutive RNG seeds starting at `start`.
pub fn seed_sweep(start: i64, count: usize) -> Vec<Perturbation> {
    (0..count)
        .map(|i| Perturbation::seed(start.wrapping_add(i as i64)))
        .collect()
}

/// Generate a 3D grid of world origins `[base + (dx, dy, dz)]` for locationality
/// testing across redstone wire hash-bucket permutations.
pub fn origin_sweep(base: [i32; 3], span_x: i32, span_y: i32, span_z: i32) -> Vec<Perturbation> {
    let mut out = Vec::with_capacity(
        (span_x.max(1) as usize) * (span_y.max(1) as usize) * (span_z.max(1) as usize),
    );
    for dy in 0..span_y.max(1) {
        for dz in 0..span_z.max(1) {
            for dx in 0..span_x.max(1) {
                out.push(Perturbation::origin([
                    base[0] + dx,
                    base[1] + dy,
                    base[2] + dz,
                ]));
            }
        }
    }
    out
}

/// Generate spam-click / mid-stroke interruption perturbations on a control block.
///
/// For each `delay` in `delays`, injects a toggle at `t = 0`, an interrupting
/// toggle at `t = delay`, and (if `recovery_dwell` is `Some(d)`) a clean pair
/// of recovery clicks afterward so `ReturnToBaseline` can verify the mechanism
/// wasn't left broken or jammed.
pub fn spam_click_sweep(
    pos: [i32; 3],
    delays: &[u64],
    recovery_dwell: Option<u64>,
) -> Vec<Perturbation> {
    delays
        .iter()
        .map(|&d| {
            let mut actions = vec![
                TimedAction {
                    tick: 0,
                    action: Action::UseBlock { pos },
                },
                TimedAction {
                    tick: d,
                    action: Action::UseBlock { pos },
                },
            ];
            if let Some(dwell) = recovery_dwell {
                actions.push(TimedAction {
                    tick: d + dwell,
                    action: Action::UseBlock { pos },
                });
                actions.push(TimedAction {
                    tick: d + dwell * 2,
                    action: Action::UseBlock { pos },
                });
            }
            Perturbation {
                label: format!("spam+{d}t"),
                rng_seed: None,
                origin: None,
                override_actions: Some(actions),
                extra_actions: Vec::new(),
            }
        })
        .collect()
}

/// Cartesian product of two perturbation lists (e.g. `seed_sweep × spam_click_sweep`).
pub fn cartesian_product(a: &[Perturbation], b: &[Perturbation]) -> Vec<Perturbation> {
    let mut out = Vec::with_capacity(a.len() * b.len());
    for pa in a {
        for pb in b {
            out.push(pa.combine(pb));
        }
    }
    out
}
