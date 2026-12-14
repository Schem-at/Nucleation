//! Bounded, deterministic placement search and pin-level timing.
use super::Point;

/// Policy for choosing among electrically routed candidates.
/// All timings here are estimates. Use the simulator to measure a workload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Objective {
    /// Stop at the first feasible result.
    #[default]
    FirstFit,
    /// Minimize the longest estimated data path.
    Speed,
    /// Minimize the number of non-air blocks.
    Blocks,
    /// Minimize the product of the three bounding dimensions.
    Volume,
}

/// Planner settings. Defaults use the first feasible layout.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlanOptions {
    /// Primary objective. Ties are broken by other physical metrics.
    pub objective: Objective,
    /// Hard limit on the inclusive bounding volume in blocks.
    pub max_volume: Option<u64>,
    /// Limit on estimated longest data path in game ticks.
    pub max_delay_gt: Option<u32>,
}

/// A connection to a single consumer. Two branches of one signal can have
/// different repeater counts. Endpoints use the compiler's signal IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimingArc {
    /// Driver signal.
    pub source: String,
    /// Receiving gate, register D contact or output contact.
    pub sink: String,
    /// Physical contact position in the unrebased build.
    pub position: Point,
    /// Propagation on this branch alone, in game ticks.
    pub wire_gt: u32,
    /// Estimated internal gate delay in game ticks. Outputs stop at probe dust.
    pub gate_gt: u32,
    /// Estimated latest arrival through this input including the gate.
    pub arrival_gt: u32,
}

/// Comparable measurements from a routed candidate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidate {
    /// Minimum extra separation of gate boxes in routing lattice steps.
    pub spacing: Point,
    /// Additional clearance from the I/O face in lattice steps.
    pub clearance: i32,
    /// Number of non-air blocks.
    pub blocks: usize,
    /// Enclosing cuboid in blocks, including air.
    pub volume: u64,
    /// Estimated maximum driver-to-contact path, in game ticks.
    pub delay_gt: u32,
    /// Estimated time from a clock lever toggle to the balanced clock taps.
    pub clock_gt: u32,
    /// Physical separation in blocks of adjacent panel rows.
    pub row_pitch: i32,
}
impl Candidate {
    pub(super) fn key(&self, goal: Objective) -> (u64, u64, u64) {
        let b = self.blocks as u64;
        let d = u64::from(self.delay_gt);
        match goal {
            Objective::Speed => (d, b, self.volume),
            Objective::Volume => (self.volume, d, b),
            _ => (b, d, self.volume),
        }
    }
}

/// Quality report for one physical plan.
#[derive(Clone, Debug, Default)]
pub struct PlanReport {
    /// Candidates that completed routing, including any over a requested budget.
    pub candidates: Vec<Candidate>,
    /// Index of the selected candidate.
    pub selected: usize,
    /// Total number of attempts, including failed routes.
    pub attempts: usize,
    /// Data timing for the selected candidate. Clock feeds are separate.
    pub arcs: Vec<TimingArc>,
    /// Ordered arc indices on the longest path to a register or output.
    pub critical_path: Vec<usize>,
    /// Physical gate locations in the selected build.
    pub sites: Vec<super::CellSite>,
    /// Forced straight bus segments in the selected build.
    pub runs: Vec<super::BusRun>,
    /// Register Q signal IDs with a local write-enable and feedback selector.
    pub enabled_registers: Vec<String>,
    /// Restored output IDs in each shared carry-cancel tower, bottom first.
    pub carry_stacks: Vec<Vec<String>>,
}
