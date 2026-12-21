//! Composable, circuit-agnostic invariants and checkers.
//!
//! Each [`Check`] inspects a post-run [`Simulation`] against a pre-run
//! [`Baseline`] and returns either `Ok(())` or a structured [`CheckFailure`]
//! carrying a stable `signature` so duplicate failures deduplicate cleanly
//! across 100k+ seed sweeps.

use std::collections::BTreeMap;

use mc_tick::{Bounds, Pos, Simulation, StateId, StopReason};

use crate::scenario::{count_total_items, RunSummary};

/// Snapshot of a warmed-up [`Simulation`] captured before running a candidate.
#[derive(Debug, Clone)]
pub struct Baseline {
    /// Bounding box of the tested contraption.
    pub bounds: Bounds,
    /// Non-air block layout inside `bounds` at baseline.
    pub layout: BTreeMap<Pos, StateId>,
    /// Total item count across containers + item entities at baseline.
    pub total_items: u64,
    /// Per-item-ID counts across containers + item entities at baseline.
    pub item_counts: BTreeMap<String, u64>,
}

impl Baseline {
    /// Capture a baseline from `sim` restricted to `bounds`.
    pub fn capture(sim: &Simulation, bounds: Bounds) -> Self {
        let layout: BTreeMap<Pos, StateId> = sim
            .world()
            .iter_non_air()
            .filter(|&(p, _)| bounds.contains(p))
            .collect();
        let total_items = count_total_items(sim);
        let mut item_counts: BTreeMap<String, u64> = BTreeMap::new();
        for inv in sim.inventories().values() {
            for stack in &inv.stacks {
                *item_counts.entry(stack.id.clone()).or_default() += u64::from(stack.count);
            }
        }
        for ent in sim.item_entities() {
            *item_counts.entry(ent.item.0.clone()).or_default() += u64::from(ent.item.1);
        }
        Self {
            bounds,
            layout,
            total_items,
            item_counts,
        }
    }
}

/// Structured failure emitted by a [`Check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFailure {
    /// Short checker identifier (e.g. `no_escaped_items`, `item_conservation`).
    pub kind: String,
    /// Grouping key used to deduplicate identical failure modes across sweeps.
    pub signature: String,
    /// Human-readable diagnostic message.
    pub message: String,
}

/// A reusable invariant checked at the end of a candidate simulation run.
pub trait Check: Send + Sync {
    /// Short name of this checker.
    fn name(&self) -> &str;

    /// Verify the invariant on `sim`.
    fn check(
        &self,
        sim: &Simulation,
        baseline: &Baseline,
        summary: &RunSummary,
    ) -> Result<(), CheckFailure>;
}

/// Fails if the engine emitted a refusal, unsupported block, or infinite-loop guard.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoRefusal;

impl Check for NoRefusal {
    fn name(&self) -> &str {
        "no_refusal"
    }

    fn check(
        &self,
        _sim: &Simulation,
        _baseline: &Baseline,
        summary: &RunSummary,
    ) -> Result<(), CheckFailure> {
        if let Some(ref why) = summary.refusal {
            return Err(CheckFailure {
                kind: self.name().into(),
                signature: format!("refusal:{why}"),
                message: format!("engine refusal: {why}"),
            });
        }
        if matches!(
            summary.stop_reason,
            StopReason::Unsupported | StopReason::EventChainLimit
        ) {
            return Err(CheckFailure {
                kind: self.name().into(),
                signature: format!("stop:{:?}", summary.stop_reason),
                message: format!("stopped abnormally: {:?}", summary.stop_reason),
            });
        }
        Ok(())
    }
}

/// Fails if the contraption did not settle (reach quiescence) within the budget.
#[derive(Debug, Default, Clone, Copy)]
pub struct MustSettle;

impl Check for MustSettle {
    fn name(&self) -> &str {
        "must_settle"
    }

    fn check(
        &self,
        sim: &Simulation,
        _baseline: &Baseline,
        summary: &RunSummary,
    ) -> Result<(), CheckFailure> {
        if !sim.is_quiescent() && summary.stop_reason != StopReason::Quiescent {
            return Err(CheckFailure {
                kind: self.name().into(),
                signature: "did_not_settle".into(),
                message: format!(
                    "circuit did not settle after {} ticks (stop={:?})",
                    summary.ticks_run, summary.stop_reason
                ),
            });
        }
        Ok(())
    }
}

/// Fails if total items across all containers and item entities changed
/// (catches voided, crushed, despawned, or duplicated shulkers/items).
#[derive(Debug, Default, Clone, Copy)]
pub struct ItemConservation;

impl Check for ItemConservation {
    fn name(&self) -> &str {
        "item_conservation"
    }

    fn check(
        &self,
        _sim: &Simulation,
        baseline: &Baseline,
        summary: &RunSummary,
    ) -> Result<(), CheckFailure> {
        if summary.total_items != baseline.total_items {
            let delta = summary.total_items as i64 - baseline.total_items as i64;
            return Err(CheckFailure {
                kind: self.name().into(),
                signature: format!("item_delta:{delta}"),
                message: format!(
                    "item count changed from {} to {} (delta {:+})",
                    baseline.total_items, summary.total_items, delta
                ),
            });
        }
        Ok(())
    }
}

/// Fails if any live item entity ended up outside the allowed bounding box
/// (catches 1-in-a-million shulker/dropper trajectory escapes).
#[derive(Debug, Clone, Copy)]
pub struct NoEscapedItems {
    /// Optional explicit containment box; defaults to `baseline.bounds`.
    pub allowed: Option<Bounds>,
}

impl Default for NoEscapedItems {
    fn default() -> Self {
        Self { allowed: None }
    }
}

impl Check for NoEscapedItems {
    fn name(&self) -> &str {
        "no_escaped_items"
    }

    fn check(
        &self,
        sim: &Simulation,
        baseline: &Baseline,
        _summary: &RunSummary,
    ) -> Result<(), CheckFailure> {
        let b = self.allowed.unwrap_or(baseline.bounds);
        let min_x = f64::from(b.min.x);
        let min_y = f64::from(b.min.y);
        let min_z = f64::from(b.min.z);
        let max_x = f64::from(b.max.x) + 1.0;
        let max_y = f64::from(b.max.y) + 1.0;
        let max_z = f64::from(b.max.z) + 1.0;

        for ent in sim.item_entities() {
            let [x, y, z] = ent.pos;
            if x < min_x || x > max_x || y < min_y || y > max_y || z < min_z || z > max_z {
                let bx = x.floor() as i32;
                let by = y.floor() as i32;
                let bz = z.floor() as i32;
                return Err(CheckFailure {
                    kind: self.name().into(),
                    signature: format!("escaped:{}:({bx},{by},{bz})", ent.item.0),
                    message: format!(
                        "item {} (x{}) escaped bounds at ({x:.2}, {y:.2}, {z:.2})",
                        ent.item.0, ent.item.1
                    ),
                });
            }
        }
        Ok(())
    }
}

/// Fails if more than `max_allowed` uncollected item entities remain after settle
/// (catches shulker boxes or drops that missed a hopper and stayed on the floor).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoLingeringItems {
    /// Maximum tolerated lingering item entities (typically `0`).
    pub max_allowed: usize,
}

impl Check for NoLingeringItems {
    fn name(&self) -> &str {
        "no_lingering_items"
    }

    fn check(
        &self,
        sim: &Simulation,
        _baseline: &Baseline,
        _summary: &RunSummary,
    ) -> Result<(), CheckFailure> {
        let ents = sim.item_entities();
        if ents.len() > self.max_allowed {
            let first = &ents[0];
            let bx = first.pos[0].floor() as i32;
            let by = first.pos[1].floor() as i32;
            let bz = first.pos[2].floor() as i32;
            return Err(CheckFailure {
                kind: self.name().into(),
                signature: format!("lingering:{}:({bx},{by},{bz})", first.item.0),
                message: format!(
                    "{} uncollected item(s) lingering (first: {} x{} at ({:.2}, {:.2}, {:.2}))",
                    ents.len(),
                    first.item.0,
                    first.item.1,
                    first.pos[0],
                    first.pos[1],
                    first.pos[2]
                ),
            });
        }
        Ok(())
    }
}

/// Fails if any block inside `baseline.bounds` differs from the initial baseline
/// after a full open/close or storage cycle.
#[derive(Debug, Default, Clone, Copy)]
pub struct ReturnToBaseline;

impl Check for ReturnToBaseline {
    fn name(&self) -> &str {
        "return_to_baseline"
    }

    fn check(
        &self,
        sim: &Simulation,
        baseline: &Baseline,
        _summary: &RunSummary,
    ) -> Result<(), CheckFailure> {
        let mut diffs = 0usize;
        let mut first_diff: Option<(Pos, StateId, StateId)> = None;

        for (&pos, &expected) in &baseline.layout {
            let actual = sim.world().get(pos);
            if actual != expected {
                diffs += 1;
                if first_diff.is_none() {
                    first_diff = Some((pos, expected, actual));
                }
            }
        }
        for (pos, actual) in sim.world().iter_non_air() {
            if baseline.bounds.contains(pos) && !baseline.layout.contains_key(&pos) {
                diffs += 1;
                if first_diff.is_none() {
                    first_diff = Some((pos, StateId::AIR, actual));
                }
            }
        }

        if diffs > 0 {
            let (pos, exp, act) = first_diff.unwrap();
            let exp_s = sim.registry().descriptor(exp).unwrap_or("minecraft:air");
            let act_s = sim.registry().descriptor(act).unwrap_or("minecraft:air");
            return Err(CheckFailure {
                kind: self.name().into(),
                signature: format!("block_drift:{diffs}:({},{},{})", pos.x, pos.y, pos.z),
                message: format!(
                    "{diffs} block(s) drifted from baseline (first at ({},{},{}): expected {exp_s}, got {act_s})",
                    pos.x, pos.y, pos.z
                ),
            });
        }
        Ok(())
    }
}

/// Closure-backed custom checker for ad-hoc assertions.
pub struct FnCheck<F> {
    name: String,
    f: F,
}

impl<F> FnCheck<F>
where
    F: Fn(&Simulation, &Baseline, &RunSummary) -> Result<(), String> + Send + Sync,
{
    /// Wrap a closure as a named [`Check`].
    pub fn new(name: impl Into<String>, f: F) -> Self {
        Self {
            name: name.into(),
            f,
        }
    }
}

impl<F> Check for FnCheck<F>
where
    F: Fn(&Simulation, &Baseline, &RunSummary) -> Result<(), String> + Send + Sync,
{
    fn name(&self) -> &str {
        &self.name
    }

    fn check(
        &self,
        sim: &Simulation,
        baseline: &Baseline,
        summary: &RunSummary,
    ) -> Result<(), CheckFailure> {
        (self.f)(sim, baseline, summary).map_err(|msg| CheckFailure {
            kind: self.name.clone(),
            signature: format!("{}:{msg}", self.name),
            message: msg,
        })
    }
}

/// Ordered collection of [`Check`]s run sequentially (stops at first failure).
#[derive(Default)]
pub struct CheckSet {
    checks: Vec<Box<dyn Check>>,
}

impl CheckSet {
    /// Create an empty check set.
    pub fn new() -> Self {
        Self { checks: Vec::new() }
    }

    /// Standard preset for piston doors: no refusals, must settle, returns to
    /// exact baseline block layout after a full close+open cycle.
    pub fn door_cycle() -> Self {
        Self::new()
            .with(NoRefusal)
            .with(MustSettle)
            .with(ReturnToBaseline)
    }

    /// Standard preset for shulker loaders/unloaders and item tech: no refusals,
    /// must settle, zero item loss, zero escaped items, zero uncollected items.
    pub fn storage_tech() -> Self {
        Self::new()
            .with(NoRefusal)
            .with(MustSettle)
            .with(ItemConservation)
            .with(NoEscapedItems::default())
            .with(NoLingeringItems { max_allowed: 0 })
    }

    /// Append a checker (builder style).
    pub fn with<C: Check + 'static>(mut self, check: C) -> Self {
        self.checks.push(Box::new(check));
        self
    }

    /// Append a checker in place.
    pub fn push<C: Check + 'static>(&mut self, check: C) {
        self.checks.push(Box::new(check));
    }

    /// Run all checkers in order; returns `Ok(())` only if every check passes.
    pub fn verify(
        &self,
        sim: &Simulation,
        baseline: &Baseline,
        summary: &RunSummary,
    ) -> Result<(), CheckFailure> {
        for c in &self.checks {
            c.check(sim, baseline, summary)?;
        }
        Ok(())
    }

    /// Whether no checkers are registered.
    pub fn is_empty(&self) -> bool {
        self.checks.is_empty()
    }
}
