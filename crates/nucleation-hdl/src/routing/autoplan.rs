//! Declarative 3D macro auto-floorplanner and multi-bus Left-Edge channel router
//! ([`AutoBoardPlanner`]).
//!
//! Synthesizes complete, collision-free, zero-crosstalk 3D multi-tile datapaths from a
//! purely declarative netlist of [`MacroSpec`] tiles and [`BusNetSpec`] buses — with zero
//! manual coordinates required:
//!
//! 1. **Multi-candidate 3D floorplanning search**: generates and physically synthesizes
//!    multiple distinct 3D topologies (`LinearEastWest`, `TwoRowUFold`,
//!    `CompactMultiBankGrid`), enforcing zero AABB overlap and evaluating exact `check_crosstalk`
//!    DRC, [`TimingBudget`] critical-path delay, bounding volume, block count, and fill density.
//! 2. **Left-Edge interval-graph 3D channel router**: packs non-overlapping horizontal bus
//!    intervals onto shared Z-corridor lanes (`ΔZ = 3`) while separating vertical X-stub
//!    columns (`ΔX >= 3`) outside macro AABBs, routing every multi-bit bus at matched 2-block
//!    vertical pitch via [`BoardRouter::route_bus`].
//! 3. **Automatic 3D bus crossing (`AutoCross`)**: detects orthogonal Y-stacked bus trunk
//!    intersections and automatically instantiates direction-matched [`even_odd_bus_cross`]
//!    bridges (`±X × ±Z`) with guaranteed clearance.
//! 4. **Shared writeback `WireOr` & `VerticalControl`**: automatically builds zero-crosstalk
//!    wire-OR landing hubs via [`BoardRouter::or_into`] for shared destinations, multi-fanout
//!    source trunks for 1-to-N producers, and vertical control routing via
//!    [`BoardRouter::glow_riser_up`], [`BoardRouter::spiral_drop_down`], and
//!    [`top_bottom_control_fanout`].

#![warn(missing_docs)]

use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::time::Duration;

/// Default wall-clock time budget for [`AutoBoardPlanner::solve`] (`30` seconds).
/// Prevents pathological boards from hanging indefinitely while leaving ample
/// headroom for complex multi-macro boards. Override with
/// [`AutoBoardPlanner::with_time_budget`] or disable via
/// [`AutoBoardPlanner::without_time_budget`].
pub const DEFAULT_TIME_BUDGET: Duration = Duration::from_secs(30);

/// WASM-safe monotonic clock wrapper (avoids panicking on `Instant::now()` under
/// `wasm32-unknown-unknown` where OS monotonic time is unavailable).
#[derive(Clone, Copy)]
struct SolveClock {
    #[cfg(not(target_arch = "wasm32"))]
    start: std::time::Instant,
}

impl SolveClock {
    fn now() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            start: std::time::Instant::now(),
        }
    }

    fn elapsed_ms(&self) -> u128 {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.start.elapsed().as_millis()
        }
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
    }

    fn deadline(&self, budget: Option<Duration>) -> SolveDeadline {
        let Some(limit) = budget else {
            return SolveDeadline::none();
        };
        if limit.is_zero() {
            return SolveDeadline::immediate(limit);
        }
        SolveDeadline {
            budget: Some(limit),
            immediate_timeout: false,
            #[cfg(not(target_arch = "wasm32"))]
            start: Some(self.start),
        }
    }
}

/// Optional solve deadline checked at candidate boundaries and inner search loops.
#[derive(Clone, Copy, Default)]
struct SolveDeadline {
    budget: Option<Duration>,
    immediate_timeout: bool,
    #[cfg(not(target_arch = "wasm32"))]
    start: Option<std::time::Instant>,
}

impl SolveDeadline {
    const fn none() -> Self {
        Self {
            budget: None,
            immediate_timeout: false,
            #[cfg(not(target_arch = "wasm32"))]
            start: None,
        }
    }

    const fn immediate(budget: Duration) -> Self {
        Self {
            budget: Some(budget),
            immediate_timeout: true,
            #[cfg(not(target_arch = "wasm32"))]
            start: None,
        }
    }

    #[inline]
    fn is_expired(&self) -> bool {
        if self.immediate_timeout {
            return true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let (Some(start), Some(budget)) = (self.start, self.budget) {
            return start.elapsed() >= budget;
        }
        false
    }

    fn check(&self, phase: &str) -> Result<(), HdlError> {
        if self.is_expired() {
            let ms = self.budget.map_or(0, |b| b.as_millis());
            return Err(err(format!(
                "AutoBoardPlanner timed out after {ms} ms during {phase}"
            )));
        }
        Ok(())
    }
}

thread_local! {
    static ACTIVE_DEADLINE: Cell<SolveDeadline> = const { Cell::new(SolveDeadline::none()) };
}

struct DeadlineGuard {
    prev: SolveDeadline,
}

impl DeadlineGuard {
    fn enter(deadline: SolveDeadline) -> Self {
        let prev = ACTIVE_DEADLINE.with(|c| c.replace(deadline));
        Self { prev }
    }
}

impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        ACTIVE_DEADLINE.with(|c| c.set(self.prev));
    }
}

#[inline]
fn active_deadline_expired() -> bool {
    ACTIVE_DEADLINE.with(|c| c.get().is_expired())
}

#[inline]
fn check_active_deadline(phase: &str) -> Result<(), HdlError> {
    ACTIVE_DEADLINE.with(|c| c.get().check(phase))
}

use crate::{
    hardware::Point,
    pla::{repeater, DUST},
    HdlError, Tile,
};

use super::board::{mirror, push_stair, BoardRouter, FLOOR};
use super::drc::{check_crosstalk, is_solid_opaque, CrosstalkIssue};
use super::patterns::{
    even_odd_bus_cross, top_bottom_control_fanout, BusPitch, DualEndDrive,
};
use super::timing::{NetTiming, TimingBudget};
use super::vertical::Dir;

mod density;

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

// ============================================================================
// Public Declarative Netlist & Report API
// ============================================================================

/// Declarative specification of one hardware macro tile placed by [`AutoBoardPlanner`].
#[derive(Debug, Clone)]
pub struct MacroSpec {
    /// Unique instance name on the board (used to qualify ports as `name.port`).
    pub name: String,
    /// Physical hardware [`Tile`] to place.
    pub tile: Tile,
    /// Pipeline / datapath stage rank (`0` = earliest stage).
    pub group: u32,
    /// Whether to mirror the tile along the X axis before placement.
    pub mirror_x: bool,
    /// Whether to mirror the tile along the Z axis before placement.
    pub mirror_z: bool,
    /// Vertical Y elevation offset applied to the placed tile origin.
    pub y_offset: i32,
    /// Optional fixed placement origin; when `None`, [`AutoBoardPlanner`] places it automatically.
    pub fixed_origin: Option<Point>,
}

impl MacroSpec {
    /// Resolve reflections and label local dust before attaching any external nets.
    pub fn physical_tile(&self) -> Tile {
        let mut tile = self.tile.clone();
        if self.mirror_x || self.mirror_z {
            tile = mirror(tile, if self.mirror_x { -1 } else { 1 }, if self.mirror_z { -1 } else { 1 });
        }
        ensure_internal_labels(&mut tile, &self.name);
        tile
    }


    /// Create a new unfixed [`MacroSpec`] at `group = 0`, `y_offset = 0`.
    pub fn new(name: impl Into<String>, tile: Tile) -> Self {
        Self {
            name: name.into(),
            tile,
            group: 0,
            mirror_x: false,
            mirror_z: false,
            y_offset: 0,
            fixed_origin: None,
        }
    }

    /// Set the pipeline/stage rank (`group`).
    pub fn group(mut self, group: u32) -> Self {
        self.group = group;
        self
    }

    /// Set X-axis mirroring.
    pub fn mirror_x(mut self, mirror_x: bool) -> Self {
        self.mirror_x = mirror_x;
        self
    }

    /// Set Z-axis mirroring.
    pub fn mirror_z(mut self, mirror_z: bool) -> Self {
        self.mirror_z = mirror_z;
        self
    }

    /// Set the vertical Y elevation offset.
    pub fn y_offset(mut self, y_offset: i32) -> Self {
        self.y_offset = y_offset;
        self
    }

    /// Pin this macro to a fixed 3D origin.
    pub fn fixed_origin(mut self, origin: Point) -> Self {
        self.fixed_origin = Some(origin);
        self
    }
}

/// Physical routing mode for a declarative [`BusNetSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusRouteMode {
    /// Allocate a dedicated collision-free channel track outside macro AABBs and route all N
    /// bits in parallel at matching Y pitch via [`BoardRouter::route_bus`].
    DirectChannel,
    /// Wire-OR into a shared destination bus landing hub via [`BoardRouter::or_into`].
    WireOr,
    /// Automatically insert [`even_odd_bus_cross`] when crossing an orthogonal Y-stacked bus trunk.
    AutoCross,
    /// Route a 1-bit control/flag/clock net vertically using [`BoardRouter::glow_riser_up`],
    /// [`BoardRouter::spiral_drop_down`], or [`top_bottom_control_fanout`] (for 1-to-N fanout).
    VerticalControl,
}

/// Declarative bus connection between a producer port and a consumer port.
#[derive(Debug, Clone)]
pub struct BusNetSpec {
    /// Logical bus name (used to label routed dust and record timing).
    pub name: String,
    /// Producer macro instance name.
    pub from_inst: String,
    /// Producer output port name.
    pub from_port: String,
    /// Consumer macro instance name.
    pub to_inst: String,
    /// Consumer input port name.
    pub to_port: String,
    /// Priority / timing weight used in floorplan scoring and track ordering.
    pub weight: u32,
    /// Physical routing mode.
    pub mode: BusRouteMode,
    /// Starting bit index on the source output port (default `0`).
    pub src_offset: usize,
    /// Starting bit index on the destination input port (default `0`).
    pub dst_offset: usize,
    /// Optional explicit bit-slice width; `None` routes the full source width.
    pub slice_width: Option<usize>,
}

impl BusNetSpec {
    /// Create a new [`BusNetSpec`] defaulting to `weight = 1` and [`BusRouteMode::DirectChannel`].
    pub fn new(
        name: impl Into<String>,
        from_inst: impl Into<String>,
        from_port: impl Into<String>,
        to_inst: impl Into<String>,
        to_port: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            from_inst: from_inst.into(),
            from_port: from_port.into(),
            to_inst: to_inst.into(),
            to_port: to_port.into(),
            weight: 1,
            mode: BusRouteMode::DirectChannel,
            src_offset: 0,
            dst_offset: 0,
            slice_width: None,
        }
    }

    /// Set the timing/wirelength optimization weight.
    pub fn weight(mut self, weight: u32) -> Self {
        self.weight = weight;
        self
    }

    /// Set the physical routing mode.
    pub fn mode(mut self, mode: BusRouteMode) -> Self {
        self.mode = mode;
        self
    }

    /// Select a sub-slice `(src_offset..src_offset + width) -> (dst_offset..dst_offset + width)`.
    pub fn slice(mut self, src_offset: usize, dst_offset: usize, width: usize) -> Self {
        self.src_offset = src_offset;
        self.dst_offset = dst_offset;
        self.slice_width = Some(width);
        self
    }

    /// Set the starting bit offset on the source output port.
    pub fn src_offset(mut self, offset: usize) -> Self {
        self.src_offset = offset;
        self
    }

    /// Set the starting bit offset on the destination input port.
    pub fn dst_offset(mut self, offset: usize) -> Self {
        self.dst_offset = offset;
        self
    }

    /// Set an explicit bit-slice width.
    pub fn width(mut self, width: usize) -> Self {
        self.slice_width = Some(width);
        self
    }

    /// Resolve effective `(src_range, dst_range)` for this net against concrete port widths.
    fn resolve_ranges(&self, src_len: usize, dst_len: usize) -> Result<(usize, usize), HdlError> {
        let w = match self.slice_width {
            Some(w) => w,
            None => src_len.saturating_sub(self.src_offset),
        };
        if w == 0 {
            return Err(err(format!("bus {:?}: zero-width bit slice", self.name)));
        }
        if self.src_offset.saturating_add(w) > src_len {
            return Err(err(format!(
                "bus {:?}: source slice {}..{} exceeds {}.{}[{}]",
                self.name,
                self.src_offset,
                self.src_offset.saturating_add(w),
                self.from_inst,
                self.from_port,
                src_len
            )));
        }
        match self.mode {
            BusRouteMode::VerticalControl => {
                if self.slice_width.is_none() && w == 1 && self.dst_offset == 0 && dst_len > 1 {
                    return Ok((1, dst_len));
                }
                if self.dst_offset.saturating_add(w) > dst_len {
                    return Err(err(format!(
                        "bus {:?}: VerticalControl destination slice {}..{} exceeds {}.{}[{}]",
                        self.name,
                        self.dst_offset,
                        self.dst_offset.saturating_add(w),
                        self.to_inst,
                        self.to_port,
                        dst_len
                    )));
                }
                Ok((w, w))
            }
            BusRouteMode::WireOr => {
                if self.dst_offset.saturating_add(w) > dst_len {
                    return Err(err(format!(
                        "bus {:?}: WireOr destination slice {}..{} exceeds {}.{}[{}]",
                        self.name,
                        self.dst_offset,
                        self.dst_offset.saturating_add(w),
                        self.to_inst,
                        self.to_port,
                        dst_len
                    )));
                }
                Ok((w, w))
            }
            _ => {
                if self.slice_width.is_none()
                    && (Some(src_len - self.src_offset) != dst_len.checked_sub(self.dst_offset))
                {
                    return Err(err(format!(
                        "bus {:?}: port width mismatch {}.{}[{}] -> {}.{}[{}]",
                        self.name,
                        self.from_inst,
                        self.from_port,
                        src_len,
                        self.to_inst,
                        self.to_port,
                        dst_len
                    )));
                }
                if self.dst_offset.saturating_add(w) > dst_len {
                    return Err(err(format!(
                        "bus {:?}: destination slice {}..{} exceeds {}.{}[{}]",
                        self.name,
                        self.dst_offset,
                        self.dst_offset.saturating_add(w),
                        self.to_inst,
                        self.to_port,
                        dst_len
                    )));
                }
                Ok((w, w))
            }
        }
    }
}

/// Optimization objective for selecting the winning candidate floorplan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlanObjective {
    /// Minimize critical bus propagation delay (`max_bus_delay_gt`), then weighted wirelength.
    Speed,
    /// Minimize 3D bounding box volume and total block count.
    Compact,
    /// Jointly optimize propagation speed, weighted wirelength, and 3D compactness.
    #[default]
    Balanced,
}

/// Hard per-axis and route timing limits, applied before scoring legal boards.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlanLimits {
    /// Inclusive maximum width, height and depth.
    pub max_dims: Option<Point>,
    /// Maximum allowed interconnect delay in game ticks.
    pub max_bus_delay_gt: Option<u32>,
}

/// Per-candidate evaluation metrics recorded during multi-topology search.
#[derive(Debug, Clone)]
pub struct CandidateSummary {
    /// Topology name (`LinearEastWest`, `TwoRowUFold`, `CompactMultiBankGrid`).
    pub topology: String,
    /// Whether the candidate passed exhaustive crosstalk DRC with 0 violations.
    pub valid_drc: bool,
    /// Number of crosstalk DRC violations detected.
    pub drc_violations: usize,
    /// Total authored non-air blocks on the synthesized board.
    pub blocks: usize,
    /// Blocks authored by placed hardware macros.
    pub macro_blocks: usize,
    /// Blocks authored by multi-bit datapath channels, shared trunks, collectors, and local routes.
    pub channel_blocks: usize,
    /// Blocks authored by 3D [`even_odd_bus_cross`] crossing bridges.
    pub crossing_blocks: usize,
    /// Blocks authored by `VerticalControl` routing and towers.
    pub vctl_blocks: usize,
    /// Bounding box volume in voxels.
    pub volume: i64,
    /// Bounding box dimensions `(dx, dy, dz)`.
    pub dims: (i32, i32, i32),
    /// Fill density percentage (`100 * blocks / volume`).
    pub fill_density_pct: f64,
    /// Worst-case routed bus delay in game ticks.
    pub max_bus_delay_gt: u32,
    /// Weighted Manhattan half-perimeter wirelength across all declared buses.
    pub weighted_hpwl: u64,
    /// RMS distance of logic cells from their XZ centroid (blocks).
    pub logic_radius: f64,
    /// Comparator and torch count per XZ block, excluding routing.
    pub logic_density: f64,
    /// Sum of weighted transverse pin offsets for multi-bit datapaths.
    pub lane_jog: u64,
    /// Number of datapath bit pairs directly aligned and facing downstream.
    pub aligned_bits: usize,
    /// Total distinct Z-channel tracks allocated.
    pub channels_used: usize,
    /// Number of 3D [`even_odd_bus_cross`] crossings automatically inserted.
    pub crossings_inserted: usize,
}

/// Summary report emitted by [`AutoBoardPlanner::solve`].
#[derive(Debug, Clone)]
pub struct AutoPlanReport {
    /// Number of candidate floorplan topologies synthesized and evaluated.
    pub candidates_tried: usize,
    /// Total number of candidate topologies attempted (including those that failed routing).
    pub candidates_attempted: usize,
    /// Number of candidate topologies that passed synthesis with 0 crosstalk DRC violations.
    pub candidates_legal: usize,
    /// Name of the winning topology.
    pub selected_topology: String,
    /// Total authored non-air blocks on the selected board.
    pub blocks: usize,
    /// Blocks authored by placed hardware macros.
    pub macro_blocks: usize,
    /// Blocks authored by multi-bit datapath channels, shared trunks, collectors, and local routes.
    pub channel_blocks: usize,
    /// Blocks authored by 3D [`even_odd_bus_cross`] crossing bridges.
    pub crossing_blocks: usize,
    /// Blocks authored by `VerticalControl` routing and towers.
    pub vctl_blocks: usize,
    /// Bounding box volume of the selected board in voxels.
    pub volume: i64,
    /// Bounding box dimensions `(dx, dy, dz)`.
    pub dims: (i32, i32, i32),
    /// Fill density percentage (`100 * blocks / volume`).
    pub fill_density_pct: f64,
    /// Total declarative buses routed.
    pub routed_buses: usize,
    /// Total individual bit wires routed across all buses.
    pub routed_bits: usize,
    /// Distinct channel tracks allocated by the Left-Edge channel allocator.
    pub channels_used: usize,
    /// Number of 3D [`even_odd_bus_cross`] bridges automatically inserted.
    pub crossings_inserted: usize,
    /// Worst-case propagation delay across all routed nets (in game ticks).
    pub max_bus_delay_gt: u32,
    /// Wall-clock solve duration in milliseconds.
    pub solve_ms: u128,
    /// Detailed metrics for every candidate topology evaluated during the search.
    pub candidates: Vec<CandidateSummary>,
    /// Topologies rejected for routing, DRC, or hard constraints.
    pub rejected: Vec<String>,
    /// DRC-clean candidates that also passed the requested limits.
    pub candidates_feasible: usize,
}

impl AutoPlanReport {
    /// Format a concise multi-line human-readable report of the solve results.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "AutoBoardPlanner: selected={} (attempted {}, legal {} in {} ms) | blocks={} (macro={}, chan={}, xing={}, vctl={}), dims={}x{}x{}, vol={}, fill={:.2}% | buses={} ({} bits), channels={}, crossings={}, max_bus_delay={} gt",
            self.selected_topology,
            self.candidates_attempted,
            self.candidates_legal,
            self.solve_ms,
            self.blocks,
            self.macro_blocks,
            self.channel_blocks,
            self.crossing_blocks,
            self.vctl_blocks,
            self.dims.0,
            self.dims.1,
            self.dims.2,
            self.volume,
            self.fill_density_pct,
            self.routed_buses,
            self.routed_bits,
            self.channels_used,
            self.crossings_inserted,
            self.max_bus_delay_gt
        );
        for c in &self.candidates {
            let _ = writeln!(
                out,
                "  candidate {:22}: drc={} blocks={:7} (m={:6} ch={:6} x={:5} vc={:6}) dims={:4}x{:3}x{:4} vol={:9} fill={:5.2}% max_delay={:3} gt hpwl={:6} ch={:2} cross={} radius={:.1} logic/area={:.3} jog={} aligned={}",
                c.topology,
                c.drc_violations,
                c.blocks,
                c.macro_blocks,
                c.channel_blocks,
                c.crossing_blocks,
                c.vctl_blocks,
                c.dims.0,
                c.dims.1,
                c.dims.2,
                c.volume,
                c.fill_density_pct,
                c.max_bus_delay_gt,
                c.weighted_hpwl,
                c.channels_used,
                c.crossings_inserted, c.logic_radius, c.logic_density, c.lane_jog, c.aligned_bits
            );
        }
        out
    }
}

/// Complete synthesized 3D board returned by [`AutoBoardPlanner::solve`].
#[derive(Debug, Clone)]
pub struct PlannedBoard {
    /// Complete physical board [`Tile`] containing all placed macros and routed interconnects.
    pub tile: Tile,
    /// Final 3D origin assigned to every macro instance.
    pub placements: BTreeMap<String, Point>,
    /// Cumulative propagation timing budget across all routed nets and towers.
    pub timing: TimingBudget,
    /// Exhaustive 3D crosstalk DRC results (empty for a valid board).
    pub drc_issues: Vec<CrosstalkIssue>,
    /// Number of candidate floorplan topologies evaluated.
    pub candidates_tried: usize,
    /// Winning floorplan topology name.
    pub selected_topology: String,
    /// Total authored non-air blocks.
    pub blocks: usize,
    /// Bounding box volume in voxels.
    pub volume: i64,
    /// Fill density percentage (`100 * blocks / volume`).
    pub fill_density_pct: f64,
    /// Number of declarative buses routed.
    pub routed_buses: usize,
    /// Total individual bit lines routed.
    pub routed_bits: usize,
    /// Number of channel tracks allocated.
    pub channels_used: usize,
    /// Number of [`even_odd_bus_cross`] bridges inserted.
    pub crossings_inserted: usize,
    /// Worst-case routed bus delay in game ticks.
    pub max_bus_delay_gt: u32,
    /// Total wall-clock solve time in milliseconds.
    pub solve_ms: u128,
    /// Full multi-candidate evaluation report.
    pub report: AutoPlanReport,
}

/// Reusable 3D macro auto-floorplanner and multi-bus channel router.
#[derive(Debug, Clone)]
pub struct AutoBoardPlanner {
    datapath_search: bool,
    objective: PlanObjective,
    time_budget: Option<Duration>,
    macros: Vec<MacroSpec>,
    buses: Vec<BusNetSpec>,
}

impl Default for AutoBoardPlanner {
    fn default() -> Self {
        Self::new(PlanObjective::default())
    }
}

impl AutoBoardPlanner {
    /// Partition before placement, retaining all cut nets (including slices and fanout).
    /// Neither subplan reserves routing aisles for the other. The caller must
    /// connect the returned interfaces before treating the result as one board.
    pub fn split_layers(self, is_compute: impl Fn(&MacroSpec) -> bool)
        -> Result<(Self, Self, Vec<BusNetSpec>), HdlError>
    {
        let mut compute = Self::new(self.objective);
        let mut control = Self::new(self.objective);
        compute.datapath_search = self.datapath_search;
        control.datapath_search = self.datapath_search;
        compute.time_budget = self.time_budget;
        control.time_budget = self.time_budget;
        let mut owner = BTreeMap::new();
        for m in self.macros {
            let primary = is_compute(&m);
            if owner.insert(m.name.clone(), primary).is_some() {
                return Err(err(format!("duplicate macro {:?}", m.name)));
            }
            if primary { compute.add_macro(m); } else { control.add_macro(m); }
        }
        let mut interface = Vec::new();
        for bus in self.buses {
            let (Some(&src),Some(&dst)) = (owner.get(&bus.from_inst),owner.get(&bus.to_inst)) else {
                return Err(err(format!("unknown endpoint of {}",bus.name)));
            };
            match (src,dst) {
                (true,true) => compute.buses.push(bus),
                (false,false) => control.buses.push(bus),
                _ => interface.push(bus),
            }
        }
        Ok((compute,control,interface))
    }


    /// Create a new [`AutoBoardPlanner`] with the given [`PlanObjective`] and
    /// [`DEFAULT_TIME_BUDGET`].
    pub fn new(objective: PlanObjective) -> Self {
        Self {
            objective,
            datapath_search: false,
            time_budget: Some(DEFAULT_TIME_BUDGET),
            macros: Vec::new(),
            buses: Vec::new(),
        }
    }

    /// Set a custom wall-clock time budget for [`Self::solve`] / [`Self::solve_with_limits`].
    /// Passing [`Duration::ZERO`] triggers a deterministic immediate timeout error.
    pub fn with_time_budget(mut self, budget: Duration) -> Self {
        self.time_budget = Some(budget);
        self
    }

    /// Disable the solve time budget (run all candidate topologies to completion).
    pub fn without_time_budget(mut self) -> Self {
        self.time_budget = None;
        self
    }

    /// Currently configured solve time budget, if any.
    pub fn time_budget(&self) -> Option<Duration> {
        self.time_budget
    }

    /// Explore tighter routing corridors and pin-aligned column placements.
    /// Original candidates remain available when a move blocks a route.
    pub fn with_datapath_search(mut self) -> Self {
        self.datapath_search = true;
        self
    }

    /// Override the optimization objective.
    pub fn with_objective(mut self, objective: PlanObjective) -> Self {
        self.objective = objective;
        self
    }

    /// Add a hardware macro specification to the board netlist.
    pub fn add_macro(&mut self, spec: MacroSpec) -> &mut Self {
        self.macros.push(spec);
        self
    }

    /// Add a declarative bus net connecting two macro ports.
    pub fn add_bus(&mut self, net: BusNetSpec) -> &mut Self {
        self.buses.push(net);
        self
    }

    /// All registered macro specifications.
    pub fn macros(&self) -> &[MacroSpec] {
        &self.macros
    }

    /// All registered bus net specifications.
    pub fn buses(&self) -> &[BusNetSpec] {
        &self.buses
    }

    /// Search candidate 3D floorplan topologies, run Left-Edge channel routing + automatic
    /// 3D crossing insertion + DRC + timing analysis on each, and return the best valid board.
    pub fn solve(&self) -> Result<PlannedBoard, HdlError> {
        self.solve_with_limits(PlanLimits::default())
    }

    /// Enforce physical envelope and timing requirements independently of scoring.
    pub fn solve_with_limits(&self, limits: PlanLimits) -> Result<PlannedBoard, HdlError> {
        let clock = SolveClock::now();
        let deadline = clock.deadline(self.time_budget);
        let _deadline_guard = DeadlineGuard::enter(deadline);
        if self.macros.is_empty() {
            return Err(err("AutoBoardPlanner::solve: no macros registered"));
        }
        deadline.check("initialization")?;

        // 1. Validate unique macro names and prepare tiles (mirror + auto-label unlabeled legacy tiles).
        let mut prepared = Vec::with_capacity(self.macros.len());
        let mut name_to_idx: BTreeMap<String, usize> = BTreeMap::new();
        for (idx, spec) in self.macros.iter().enumerate() {
            if spec.name.is_empty() || spec.name.contains('.') {
                return Err(err(format!("invalid macro name {:?}", spec.name)));
            }
            if name_to_idx.insert(spec.name.clone(), idx).is_some() {
                return Err(err(format!("duplicate macro name {:?}", spec.name)));
            }
            let tile = spec.physical_tile();
            let (lmin, lmax) = if tile.build.cells.is_empty() {
                ((0, 0, 0), (0, 0, 0))
            } else {
                tile.build.bounds()
            };
            prepared.push(PreparedMacro {
                logic: density::Moments::of(&tile),
                spec: spec.clone(),
                tile,
                local_min: lmin,
                local_max: lmax,
            });
        }

        // Timing and dust labels must identify a single logical bus.
        let mut names = std::collections::BTreeSet::new();
        for bus in &self.buses {
            if bus.name.is_empty() || !names.insert(&bus.name) {
                return Err(err(format!("empty or duplicate bus name {:?}", bus.name)));
            }
            let &fi = name_to_idx.get(&bus.from_inst).ok_or_else(|| {
                err(format!(
                    "bus {:?}: unknown source instance {:?}",
                    bus.name, bus.from_inst
                ))
            })?;
            let &ti = name_to_idx.get(&bus.to_inst).ok_or_else(|| {
                err(format!(
                    "bus {:?}: unknown destination instance {:?}",
                    bus.name, bus.to_inst
                ))
            })?;
            let src = prepared[fi].tile.outputs.get(&bus.from_port).ok_or_else(|| {
                err(format!(
                    "bus {:?}: missing output port {}.{}",
                    bus.name, bus.from_inst, bus.from_port
                ))
            })?;
            let dst = prepared[ti].tile.inputs.get(&bus.to_port).ok_or_else(|| {
                err(format!(
                    "bus {:?}: missing input port {}.{}",
                    bus.name, bus.to_inst, bus.to_port
                ))
            })?;
            bus.resolve_ranges(src.len(), dst.len())?;
        }

        // 2. Keep the four baseline topologies as fallbacks for the optional datapath search.
        use TopologyKind::*;
        let mut topologies = vec![
            (LinearEastWest, 100, false, false),
            (TwoRowUFold, 100, false, false),
            (CompactMultiBankGrid, 100, false, false),
            (Compact2DCavityGrid, 100, false, false),
        ];
        if self.datapath_search {
            topologies.extend([
                (Compact2DCavityGrid, 100, false, true),
                (Compact2DCavityGrid, 100, true, true),
                (Compact2DCavityGrid, 85, false, true),
                (Compact2DCavityGrid, 70, true, true),
                (Compact2DCavityGrid, 70, false, true),
                (Compact2DCavityGrid, 90, false, true),
                (CompactMultiBankGrid, 85, false, true),
            ]);
        }

        if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
            eprintln!("=== AutoBoardPlanner Macro Geometry ({} macros) ===", prepared.len());
            for m in &prepared {
                let (dx, dy, dz) = m.dims();
                let ins: Vec<String> = m
                    .tile
                    .inputs
                    .iter()
                    .map(|(k, v)| format!("{k}[{}]@{:?}", v.len(), v[0]))
                    .collect();
                let outs: Vec<String> = m
                    .tile
                    .outputs
                    .iter()
                    .map(|(k, v)| format!("{k}[{}]@{:?}", v.len(), v[0]))
                    .collect();
                eprintln!(
                    "  g{} {:10}: {:3}x{:3}x{:3} (min={:?}, max={:?}) blk={:6} | in=[{}] out=[{}]",
                    m.spec.group,
                    m.spec.name,
                    dx,
                    dy,
                    dz,
                    m.local_min,
                    m.local_max,
                    m.tile.build.cells.len(),
                    ins.join(", "),
                    outs.join(", ")
                );
            }
        }

        let candidates_attempted = topologies.len();
        let mut evaluated: Vec<EvaluatedCandidate> = Vec::new();
        let mut summaries: Vec<CandidateSummary> = Vec::new();
        let mut failure_reasons: Vec<String> = Vec::new();

        for (kind, padding, align, reserve) in topologies {
            deadline.check("candidate topology search")?;
            let mut label = kind.name().to_owned();
            if reserve { label.push_str("-return"); }
            if padding != 100 { label.push_str(&format!("-{padding}")); }
            if align { label.push_str("-aligned"); }
            let placement_plan = build_candidate_placement(kind, &prepared, &self.buses, padding, align, reserve);
            deadline.check("candidate placement")?;
            match synthesize_candidate(&placement_plan, &prepared, &name_to_idx, &self.buses) {
                Ok(mut cand) => {
                    deadline.check("candidate synthesis")?;
                    cand.summary.topology = label.clone();
                    if std::env::var_os("AUTOPLAN_DEBUG").is_some() && !cand.drc_issues.is_empty() {
                        eprintln!(
                            "AutoBoardPlanner: candidate {} had {} DRC violations:",
                            label,
                            cand.drc_issues.len()
                        );
                        for iss in cand.drc_issues.iter().take(5) {
                            eprintln!("    DRC: {}", iss.message);
                        }
                    }
                    if !cand.drc_issues.is_empty() {
                        failure_reasons.push(format!(
                            "{}: {} DRC violations (first: {})",
                            label,
                            cand.drc_issues.len(),
                            cand.drc_issues[0].message
                        ));
                    }
                    summaries.push(cand.summary.clone());
                    evaluated.push(cand);
                }
                Err(e) => {
                    deadline.check("candidate synthesis")?;
                    if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
                        eprintln!("AutoBoardPlanner: candidate {} failed: {e}", kind.name());
                    }
                    failure_reasons.push(format!("{}: {e}", kind.name()));
                }
            }
        }

        let candidates_legal = evaluated.iter().filter(|c| c.summary.valid_drc).count();
        if candidates_legal == 0 {
            return Err(err(format!(
                "AutoBoardPlanner::solve: 0/{candidates_attempted} candidates achieved 0 DRC violations:\n  {}",
                failure_reasons.join("\n  ")
            )));
        }

        evaluated.retain(|candidate| {
            let s = &candidate.summary;
            if !s.valid_drc {
                return false;
            }
            if let Some((x, y, z)) = limits.max_dims {
                if s.dims.0 > x || s.dims.1 > y || s.dims.2 > z {
                    failure_reasons.push(format!("{}: {:?} exceeds max_dims {:?}", s.topology, s.dims, (x, y, z)));
                    return false;
                }
            }
            if let Some(max) = limits.max_bus_delay_gt {
                if s.max_bus_delay_gt > max {
                    failure_reasons.push(format!("{}: {} gt exceeds max_bus_delay_gt {max}", s.topology, s.max_bus_delay_gt));
                    return false;
                }
            }
            true
        });
        let candidates_feasible = evaluated.len();
        if candidates_feasible == 0 {
            return Err(err(format!("no legal layout meets limits:\n  {}", failure_reasons.join("\n  "))));
        }

        // 3. Select the best legal (0-DRC) candidate according to `self.objective`.
        let best_idx = select_best_candidate(&evaluated, self.objective, self.datapath_search)?;
        let winner = evaluated.swap_remove(best_idx);
        let solve_ms = clock.elapsed_ms();

        let report = AutoPlanReport {
            candidates_tried: summaries.len(),
            candidates_attempted,
            candidates_legal,
            selected_topology: winner.summary.topology.clone(),
            blocks: winner.summary.blocks,
            macro_blocks: winner.summary.macro_blocks,
            channel_blocks: winner.summary.channel_blocks,
            crossing_blocks: winner.summary.crossing_blocks,
            vctl_blocks: winner.summary.vctl_blocks,
            volume: winner.summary.volume,
            dims: winner.summary.dims,
            fill_density_pct: winner.summary.fill_density_pct,
            routed_buses: winner.routed_buses,
            routed_bits: winner.routed_bits,
            channels_used: winner.summary.channels_used,
            crossings_inserted: winner.summary.crossings_inserted,
            max_bus_delay_gt: winner.summary.max_bus_delay_gt,
            solve_ms,
            candidates: summaries,
            candidates_feasible,
            rejected: failure_reasons,
        };

        Ok(PlannedBoard {
            tile: winner.tile,
            placements: winner.placements,
            timing: winner.timing,
            drc_issues: winner.drc_issues,
            candidates_tried: report.candidates_tried,
            selected_topology: report.selected_topology.clone(),
            blocks: report.blocks,
            volume: report.volume,
            fill_density_pct: report.fill_density_pct,
            routed_buses: report.routed_buses,
            routed_bits: report.routed_bits,
            channels_used: report.channels_used,
            crossings_inserted: report.crossings_inserted,
            max_bus_delay_gt: report.max_bus_delay_gt,
            solve_ms: report.solve_ms,
            report,
        })
    }
}

// ============================================================================
// Internal Data Structures
// ============================================================================

struct PreparedMacro {
    logic: density::Moments,
    spec: MacroSpec,
    tile: Tile,
    local_min: Point,
    local_max: Point,
}

impl PreparedMacro {
    fn dims(&self) -> (i32, i32, i32) {
        (
            self.local_max.0 - self.local_min.0 + 1,
            self.local_max.1 - self.local_min.1 + 1,
            self.local_max.2 - self.local_min.2 + 1,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TopologyKind {
    LinearEastWest,
    TwoRowUFold,
    CompactMultiBankGrid,
    Compact2DCavityGrid,
}

impl TopologyKind {
    fn name(self) -> &'static str {
        match self {
            TopologyKind::LinearEastWest => "LinearEastWest",
            TopologyKind::TwoRowUFold => "TwoRowUFold",
            TopologyKind::CompactMultiBankGrid => "CompactMultiBankGrid",
            TopologyKind::Compact2DCavityGrid => "Compact2DCavityGrid",
        }
    }

    fn is_compact_grid(self) -> bool {
        matches!(
            self,
            TopologyKind::CompactMultiBankGrid | TopologyKind::Compact2DCavityGrid
        )
    }
}

/// Multi-driver Wire-OR collector spine merging >= 2 channel buses from the SAME source
/// column `c_src` (all exiting East) into one destination port `(ti, to_port)`.
#[derive(Debug, Clone)]
struct ColCollectorSpec {
    c_src: usize,
    ti: usize,
    to_port: String,
    bus_idxs: Vec<usize>,
    /// True if destination `ti` is in `c_src + 1` AND has no other channel drivers.
    direct_to_dst: bool,
}

/// Multi-sink fanout Z-trunk feeding >= 2 channel sinks in the SAME destination column `c_dst`
/// (all entering West, `Dir::East`) from one producer `(fi, from_port)`.
#[derive(Debug, Clone)]
struct ColFanoutSpec {
    fi: usize,
    from_port: String,
    c_dst: usize,
    bus_idxs: Vec<usize>,
    /// True if producer `fi` is in `c_dst - 1` (adjacent column).
    adjacent_src: bool,
}

/// Directed physical network decomposition for a columnar placement (`CompactMultiBankGrid`).
#[derive(Debug, Clone, Default)]
struct DirectedNetAnalysis {
    collectors: Vec<ColCollectorSpec>,
    fanouts: Vec<ColFanoutSpec>,
    /// Single-source, single-sink adjacent-column buses eligible for direct inter-column routing.
    local_direct: Vec<usize>,
}

/// Macro placement metadata for one candidate topology.
struct CandidatePlacement {
    kind: TopologyKind,
    /// Placement origin for each macro index.
    origins: Vec<Point>,
    /// World AABB `(min, max)` for each macro index.
    aabbs: Vec<(Point, Point)>,
    /// Row index (`0` = north/only row, `1` = south row in `TwoRowUFold`).
    rows: Vec<usize>,
    /// Column index for each macro (`CompactMultiBankGrid`).
    cols: Vec<usize>,
    /// Unified `[col_min_x, col_max_x]` per macro (identical across macros stacked in a column).
    col_x_span: Vec<(i32, i32)>,
    /// Optional central Z channel `(z_lo, z_hi)` between North and South rows (`TwoRowUFold`).
    mid_z_band: Option<(i32, i32)>,
    /// Directed physical network analysis (populated for `CompactMultiBankGrid` / `Compact2DCavityGrid`).
    directed: DirectedNetAnalysis,
    /// Verified clear channel escape side (`North` / `South`) for cavity-placed macros.
    cavity_forced_side: BTreeMap<usize, ChannelSide>,
}

struct EvaluatedCandidate {
    tile: Tile,
    placements: BTreeMap<String, Point>,
    timing: TimingBudget,
    drc_issues: Vec<CrosstalkIssue>,
    routed_buses: usize,
    routed_bits: usize,
    summary: CandidateSummary,
}

// ============================================================================
// 1. Auto-Labeling Unlabeled Legacy Macro Tiles (Preserves Strict Crosstalk DRC)
// ============================================================================

/// Assign deterministic connected-component net labels to any unlabeled dust voxels inside a
/// macro tile before board placement, respecting exact vanilla Minecraft dust connectivity.
fn ensure_internal_labels(tile: &mut Tile, prefix: &str) {
    let cells = &tile.build.cells;
    let mut unlabeled: BTreeSet<Point> = BTreeSet::new();
    for (&p, state) in cells {
        if state.starts_with("minecraft:redstone_wire") && !tile.build.labels.contains_key(&p) {
            unlabeled.insert(p);
        }
    }
    if unlabeled.is_empty() {
        return;
    }

    let is_dust = |p: Point| {
        cells
            .get(&p)
            .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
    };
    let is_solid = |p: Point| cells.get(&p).is_some_and(|s| is_solid_opaque(s));
    let is_target = |p: Point| cells.get(&p).is_some_and(|s| s.starts_with("minecraft:target"));

    let mut comp_id = 0usize;
    while let Some(&start) = unlabeled.iter().next() {
        let mut queue = VecDeque::new();
        let mut members = Vec::new();
        unlabeled.remove(&start);
        queue.push_back(start);

        while let Some(p) = queue.pop_front() {
            members.push(p);
            let (x, y, z) = p;

            // Horizontal dust neighbors.
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let h = (x + dx, y, z + dz);
                if unlabeled.remove(&h) {
                    queue.push_back(h);
                }
                // Indirect coupling through a shared target block.
                if is_target(h) {
                    for (tx, ty, tz) in [
                        (h.0 + 1, h.1, h.2),
                        (h.0 - 1, h.1, h.2),
                        (h.0, h.1, h.2 + 1),
                        (h.0, h.1, h.2 - 1),
                        (h.0, h.1 + 1, h.2),
                    ] {
                        if unlabeled.remove(&(tx, ty, tz)) {
                            queue.push_back((tx, ty, tz));
                        }
                    }
                }
            }

            // Diagonal upward neighbors (when not ceiling-cut at `(x, y + 1, z)`).
            if !is_solid((x, y + 1, z)) {
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let u = (x + dx, y + 1, z + dz);
                    if unlabeled.remove(&u) {
                        queue.push_back(u);
                    }
                }
            }

            // Diagonal downward neighbors (when lower cell `d` is not ceiling-cut at `(d.0, y, d.2)`).
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let d = (x + dx, y - 1, z + dz);
                if is_dust(d) && !is_solid((x + dx, y, z + dz)) && unlabeled.remove(&d) {
                    queue.push_back(d);
                }
            }
        }

        // If any member touches an already-labeled dust cell, inherit its label; else mint a new one.
        let mut inherited: Option<String> = None;
        'find_lbl: for &(mx, my, mz) in &members {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = (mx + dx, my, mz + dz);
                if let Some(lbl) = tile.build.labels.get(&nb) {
                    if is_dust(nb) {
                        inherited = Some(lbl.clone());
                        break 'find_lbl;
                    }
                }
            }
            if !is_solid((mx, my + 1, mz)) {
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let nb = (mx + dx, my + 1, mz + dz);
                    if let Some(lbl) = tile.build.labels.get(&nb) {
                        if is_dust(nb) {
                            inherited = Some(lbl.clone());
                            break 'find_lbl;
                        }
                    }
                }
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = (mx + dx, my - 1, mz + dz);
                if is_dust(nb) && !is_solid((mx + dx, my, mz + dz)) {
                    if let Some(lbl) = tile.build.labels.get(&nb) {
                        inherited = Some(lbl.clone());
                        break 'find_lbl;
                    }
                }
            }
        }
        let label = inherited.unwrap_or_else(|| {
            let s = format!("{prefix}_int{comp_id}");
            comp_id += 1;
            s
        });
        for m in members {
            tile.build.labels.insert(m, label.clone());
        }
    }
}

// ============================================================================
// 2. Multi-Candidate 3D Floorplan Placement Generators
// ============================================================================

fn build_candidate_placement(
    kind: TopologyKind,
    prepared: &[PreparedMacro],
    buses: &[BusNetSpec],
    padding: i32,
    align: bool,
    reserve: bool,
) -> CandidatePlacement {
    let n = prepared.len();

    // Count outgoing/incoming multi-bit buses (and `y >= 0` VerticalControl inputs/outputs) per macro
    // to size X corridors cleanly without crowding West/East control pins behind multi-bit stubs.
    let mut out_cnt = vec![0usize; n];
    let mut in_cnt = vec![0usize; n];
    let mut vctl_in_cnt = vec![0usize; n];
    let mut vctl_out_y0_cnt = vec![0usize; n];
    let mut has_autocross = false;
    for bus in buses {
        if bus.mode == BusRouteMode::AutoCross {
            has_autocross = true;
        }
        if bus.mode == BusRouteMode::VerticalControl {
            if let Some(i) = prepared.iter().position(|m| m.spec.name == bus.to_inst) {
                if let Some(pts) = prepared[i].tile.inputs.get(&bus.to_port) {
                    if pts.iter().any(|p| p.1 + prepared[i].spec.y_offset >= 0) {
                        vctl_in_cnt[i] += 1;
                    }
                }
            }
            if let Some(i) = prepared.iter().position(|m| m.spec.name == bus.from_inst) {
                if let Some(pts) = prepared[i].tile.outputs.get(&bus.from_port) {
                    if pts.iter().any(|p| p.1 + prepared[i].spec.y_offset >= 0) {
                        vctl_out_y0_cnt[i] += pts.len();
                    }
                }
            }
            continue;
        }
        if let Some(i) = prepared.iter().position(|m| m.spec.name == bus.from_inst) {
            out_cnt[i] += 1;
        }
        if let Some(i) = prepared.iter().position(|m| m.spec.name == bus.to_inst) {
            in_cnt[i] += 1;
        }
    }

    let east_pad = |i: usize| -> i32 {
        let vp = if vctl_out_y0_cnt[i] >= 4 {
            28
        } else if vctl_out_y0_cnt[i] > 0 {
            12
        } else {
            0
        };
        (8 + 5 * (out_cnt[i] as i32) + vp).max(12)
    };
    let west_pad = |i: usize| -> i32 {
        let vp = if vctl_in_cnt[i] > 0 {
            2 * (vctl_in_cnt[i] as i32) + 6
        } else {
            0
        };
        (8 + 5 * (in_cnt[i] as i32) + vp).max(12)
    };

    let mut unfixed: Vec<usize> = (0..n)
        .filter(|&i| prepared[i].spec.fixed_origin.is_none())
        .collect();
    unfixed.sort_by(|&a, &b| {
        prepared[a]
            .spec
            .group
            .cmp(&prepared[b].spec.group)
            .then_with(|| prepared[a].spec.name.cmp(&prepared[b].spec.name))
    });

    let mut origins = vec![(0, 0, 0); n];
    let mut rows = vec![0usize; n];
    let mut cols = vec![0usize; n];
    let mut mid_z_band = None;

    // Place fixed macros first.
    let mut placed_boxes: Vec<(Point, Point)> = Vec::new();
    for (i, m) in prepared.iter().enumerate() {
        if let Some(orig) = m.spec.fixed_origin {
            origins[i] = (orig.0, orig.1 + m.spec.y_offset, orig.2);
            placed_boxes.push(world_aabb(m, origins[i]));
        }
    }

    match kind {
        TopologyKind::LinearEastWest => {
            let mut cursor_x = 0i32;
            for (c_idx, &i) in unfixed.iter().enumerate() {
                let m = &prepared[i];
                let wp = west_pad(i);
                let ep = east_pad(i);
                let mut ox = cursor_x + wp - m.local_min.0;
                let oz = -(m.local_min.2 + m.local_max.2) / 2;
                let oy = m.spec.y_offset;
                ox = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 6).0;
                origins[i] = (ox, oy, oz);
                rows[i] = 0;
                cols[i] = c_idx;
                let aabb = world_aabb(m, origins[i]);
                placed_boxes.push(aabb);
                cursor_x = aabb.1 .0 + ep;
            }
        }
        TopologyKind::TwoRowUFold => {
            let split = if unfixed.len() <= 1 {
                unfixed.len()
            } else {
                unfixed.len().div_ceil(2)
            };
            let north_list = &unfixed[..split];
            let south_list = &unfixed[split..];

            // Size central `Mid` channel generously for cross-row tracks + AutoCross bridges.
            let chan_bus_cnt = buses
                .iter()
                .filter(|b| b.mode != BusRouteMode::VerticalControl)
                .count() as i32;
            let mid_height = if has_autocross {
                (68).max(28 + 14 * chan_bus_cnt).min(680)
            } else {
                (28 + 8 * chan_bus_cnt).min(480)
            };
            let mid_lo = -(mid_height / 2);
            let mid_hi = mid_lo + mid_height;
            mid_z_band = Some((mid_lo, mid_hi));

            // North row: left-to-right (+X), sitting strictly north of `mid_lo - 4`.
            let north_z_ceil = mid_lo - 4;
            let mut cursor_x = 0i32;
            let mut north_right_x = 0i32;
            for (c_idx, &i) in north_list.iter().enumerate() {
                let m = &prepared[i];
                let ox = cursor_x + west_pad(i) - m.local_min.0;
                let oz = north_z_ceil - m.local_max.2;
                let oy = m.spec.y_offset;
                let orig = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 6);
                origins[i] = orig;
                rows[i] = 0;
                cols[i] = c_idx;
                let aabb = world_aabb(m, orig);
                placed_boxes.push(aabb);
                cursor_x = aabb.1 .0 + east_pad(i);
                north_right_x = north_right_x.max(aabb.1 .0);
            }

            // South row: U-folded right-to-left (-X) starting aligned with North row's right edge,
            // sitting strictly south of `mid_hi + 4` so stage N-1 sits directly south of stage 0!
            let south_z_floor = mid_hi + 4;
            let mut cursor_right = north_right_x;
            for (idx_s, &i) in south_list.iter().enumerate() {
                let m = &prepared[i];
                let ox = cursor_right - east_pad(i) - m.local_max.0;
                let oz = south_z_floor - m.local_min.2;
                let oy = m.spec.y_offset;
                let orig = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 6);
                origins[i] = orig;
                rows[i] = 1;
                cols[i] = idx_s;
                let aabb = world_aabb(m, orig);
                placed_boxes.push(aabb);
                cursor_right = aabb.0 .0 - west_pad(i);
            }
        }
        TopologyKind::CompactMultiBankGrid | TopologyKind::Compact2DCavityGrid => {
            // Group unfixed macros into X-columns by `group` rank; if every group has size 1
            // and `unfixed.len() >= 4`, fold into a balanced 2D grid of columns.
            let mut by_group: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
            for &i in &unfixed {
                by_group.entry(prepared[i].spec.group).or_default().push(i);
            }
            let mut columns: Vec<Vec<usize>> = if by_group.len() == unfixed.len() && unfixed.len() >= 4
            {
                let num_cols = (unfixed.len() as f64).sqrt().ceil() as usize;
                let mut cols_vec = vec![Vec::new(); num_cols];
                for (pos, &i) in unfixed.iter().enumerate() {
                    cols_vec[pos % num_cols].push(i);
                }
                cols_vec.into_iter().filter(|c| !c.is_empty()).collect()
            } else {
                by_group.into_values().collect()
            };

            let name_map: BTreeMap<&str, usize> = prepared
                .iter()
                .enumerate()
                .map(|(i, m)| (m.spec.name.as_str(), i))
                .collect();

            // For `Compact2DCavityGrid`, run general connectivity-driven 2D folding transforms:
            //   A) Pull compact single-input sink macros into producer's next column `c_src + 1`
            //   B) Extract feedback/loop macros for voxel-exact 3D cavity packing near their centroid
            //   C) Fold trailing return-heavy wide banks into the North pocket of `c_dst - 1`
            let mut cavity_macros: Vec<(usize, usize)> = Vec::new();
            let mut folded_north_banks: BTreeSet<usize> = BTreeSet::new();
            let mut pulled_south_sinks: BTreeSet<usize> = BTreeSet::new();
            if kind == TopologyKind::Compact2DCavityGrid && columns.len() >= 3 {
                fold_columns_for_cavity_grid(
                    prepared,
                    buses,
                    &name_map,
                    &mut columns,
                    &mut cavity_macros,
                    &mut folded_north_banks,
                    &mut pulled_south_sinks,
                );
            }

            // Assign tentative column indices so we can normalize directed physical networks
            // BEFORE computing sibling ordering, Z-gaps, and X corridor padding!
            let mut tmp_cols = vec![usize::MAX; n];
            for (c_idx, col_macros) in columns.iter().enumerate() {
                for &i in col_macros {
                    tmp_cols[i] = c_idx;
                }
            }
            let directed = analyze_directed_networks(prepared, &name_map, buses, &tmp_cols);

            // Detect per-macro membership in West fanout trunks and East Wire-OR collectors,
            // plus whether a macro has any `y >= 0` West-facing VerticalControl input pin.
            let mut col_fanouts_by_col: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            for (fi_idx, f) in directed.fanouts.iter().enumerate() {
                col_fanouts_by_col.entry(f.c_dst).or_default().push(fi_idx);
            }
            let mut col_colls_by_col: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
            for (ci_idx, c) in directed.collectors.iter().enumerate() {
                col_colls_by_col.entry(c.c_src).or_default().push(ci_idx);
            }
            let has_west_y0_vctl = |m_idx: usize| -> bool {
                buses.iter().any(|b| {
                    b.mode == BusRouteMode::VerticalControl
                        && name_map.get(b.to_inst.as_str()) == Some(&m_idx)
                        && prepared[m_idx].tile.inputs.get(&b.to_port).is_some_and(|pts| {
                            !pts.is_empty()
                                && pts[0].1 + prepared[m_idx].spec.y_offset >= 0
                                && infer_input_info(&prepared[m_idx].tile, pts).entry_dir == Dir::East
                        })
                })
            };

            // Topologically order siblings inside each column so shared trunks/collectors stay
            // contiguous and non-overlapping, and macros with `y >= 0` West control pins sit at
            // the outer edge of dual-trunk overlap (zero enclosed control pockets!).
            for (c_idx, col_macros) in columns.iter_mut().enumerate() {
                if col_macros.len() <= 1 {
                    continue;
                }
                let f_list = col_fanouts_by_col.get(&c_idx).cloned().unwrap_or_default();
                let c_list = col_colls_by_col.get(&c_idx).cloned().unwrap_or_default();
                if f_list.is_empty() && c_list.is_empty() {
                    continue;
                }
                // Identify primary (larger/non-adjacent = inner) and secondary (adjacent/smaller = outer)
                // West fanout trunks on this column, plus primary East collector.
                let mut f_sorted = f_list.clone();
                f_sorted.sort_by_key(|&idx| {
                    let f = &directed.fanouts[idx];
                    (!f.adjacent_src, f.bus_idxs.len(), idx)
                });
                let outer_fan = if f_sorted.len() >= 2 {
                    Some(f_sorted[0])
                } else {
                    None
                };
                let inner_fan = if f_sorted.len() >= 2 {
                    Some(f_sorted[1])
                } else {
                    f_sorted.first().copied()
                };
                let prim_coll = c_list
                    .iter()
                    .copied()
                    .max_by_key(|&idx| directed.collectors[idx].bus_idxs.len());

                let in_fan = |m_idx: usize, f_opt: Option<usize>| -> bool {
                    f_opt.is_some_and(|fi| {
                        directed.fanouts[fi]
                            .bus_idxs
                            .iter()
                            .any(|&bi| name_map.get(buses[bi].to_inst.as_str()) == Some(&m_idx))
                    })
                };
                let in_coll = |m_idx: usize| -> bool {
                    prim_coll.is_some_and(|ci| {
                        directed.collectors[ci]
                            .bus_idxs
                            .iter()
                            .any(|&bi| name_map.get(buses[bi].from_inst.as_str()) == Some(&m_idx))
                    })
                };

                if outer_fan.is_some() && inner_fan.is_some() {
                    // Dual West fanout trunks (e.g. EX column):
                    // Put `!coll` dual members NORTHMOST (so their East out clears `coll`),
                    // then `coll` dual members, then `inner_fan`-only members SOUTH (so `T_inner`
                    // protrudes cleanly to the South -> `HubSouth`, matching South-side `rf.q0`!),
                    // then `coll`-only members SOUTHMOST (`wb_col5` stays 100% contiguous!).
                    col_macros.sort_by(|&a, &b| {
                        let key = |m: usize| {
                            let fi = in_fan(m, inner_fan);
                            let fo = in_fan(m, outer_fan);
                            let co = in_coll(m);
                            let bucket: u8 = match (fi, fo, co) {
                                (true, true, false) => 0,
                                (true, true, true) => 1,
                                (true, false, true) => 2,
                                (false, false, true) => 3,
                                (true, false, false) => 4,
                                _ => 5,
                            };
                            (bucket, has_west_y0_vctl(m), prepared[m].spec.name.as_str())
                        };
                        key(a).cmp(&key(b))
                    });
                } else {
                    // Single West trunk and/or East collector:
                    // Keep trunk members contiguous (macros with non-trunk West pins whose trunk
                    // pin is southmost come BEFORE pure-trunk siblings so trunk never blocks them!),
                    // and keep collector members contiguous!
                    let has_other_west_in = |m: usize| -> (bool, i32) {
                        let mut other_z_min = i32::MAX;
                        let mut trunk_z = 0i32;
                        let mut found_other = false;
                        for (bi, bus) in buses.iter().enumerate() {
                            if bus.mode == BusRouteMode::VerticalControl {
                                continue;
                            }
                            if name_map.get(bus.to_inst.as_str()) != Some(&m) {
                                continue;
                            }
                            let z = prepared[m].tile.inputs[&bus.to_port][0].2;
                            if inner_fan.is_some_and(|fi| directed.fanouts[fi].bus_idxs.contains(&bi)) {
                                trunk_z = z;
                            } else {
                                found_other = true;
                                other_z_min = other_z_min.min(z);
                            }
                        }
                        (found_other && other_z_min < trunk_z, trunk_z)
                    };
                    let has_other_east_south = |m: usize| -> bool {
                        let mut coll_z = i32::MAX;
                        let mut other_z_max = i32::MIN;
                        let mut found_other = false;
                        for (bi, bus) in buses.iter().enumerate() {
                            if bus.mode == BusRouteMode::VerticalControl {
                                continue;
                            }
                            if name_map.get(bus.from_inst.as_str()) != Some(&m) {
                                continue;
                            }
                            let z = prepared[m].tile.outputs[&bus.from_port][0].2;
                            if prim_coll.is_some_and(|ci| directed.collectors[ci].bus_idxs.contains(&bi)) {
                                coll_z = z;
                            } else {
                                found_other = true;
                                other_z_max = other_z_max.max(z);
                            }
                        }
                        found_other && coll_z != i32::MAX && other_z_max > coll_z
                    };
                    col_macros.sort_by(|&a, &b| {
                        let key = |m: usize| {
                            let fi = in_fan(m, inner_fan);
                            let co = in_coll(m);
                            let (non_trunk_north, _) = has_other_west_in(m);
                            let other_east_south = has_other_east_south(m);
                            // If a collector member has a non-collector East output SOUTH of its
                            // collector output (and also belongs to the West trunk with non-trunk
                            // West pins NORTH of its trunk pin), put pure-collector siblings NORTH
                            // of it and pure-trunk siblings SOUTH of it!
                            let bucket: u8 = if co && !fi {
                                0
                            } else if fi && ((co && other_east_south) || non_trunk_north) {
                                1
                            } else if fi {
                                2
                            } else {
                                3
                            };
                            (bucket, prepared[m].spec.name.as_str())
                        };
                        key(a).cmp(&key(b))
                    });
                }
            }

            // Compute directed-network-aware per-column padding (counting physical trunks/collectors
            // instead of N duplicate logical edges!).
            let mut col_west_pads: Vec<i32> = Vec::with_capacity(columns.len());
            let mut col_east_pads: Vec<i32> = Vec::with_capacity(columns.len());
            let mut cursor_x = 0i32;
            for (c_idx, col_macros) in columns.iter().enumerate() {
                let f_list = col_fanouts_by_col.get(&c_idx).cloned().unwrap_or_default();
                let c_list = col_colls_by_col.get(&c_idx).cloned().unwrap_or_default();

                // Count unique physical channel ports on West and East faces of this column.
                let mut west_ports: BTreeSet<(usize, String)> = BTreeSet::new();
                let mut east_ports: BTreeSet<(usize, String)> = BTreeSet::new();
                let mut west_vctl_y0 = 0i32;
                let mut west_vctl_neg = 0i32;
                let mut east_vctl_y0 = 0i32;
                let mut fan_bus_set: BTreeSet<usize> = BTreeSet::new();
                for &fi in &f_list {
                    fan_bus_set.extend(directed.fanouts[fi].bus_idxs.iter().copied());
                }
                let mut coll_bus_set: BTreeSet<usize> = BTreeSet::new();
                for &ci in &c_list {
                    coll_bus_set.extend(directed.collectors[ci].bus_idxs.iter().copied());
                }
                let col_set: BTreeSet<usize> = col_macros.iter().copied().collect();
                let local_dir_set: BTreeSet<usize> =
                    directed.local_direct.iter().copied().collect();
                for (bi, bus) in buses.iter().enumerate() {
                    if bus.mode == BusRouteMode::VerticalControl {
                        if let Some(&ti) = name_map.get(bus.to_inst.as_str()) {
                            if col_set.contains(&ti) {
                                if let Some(pts) = prepared[ti].tile.inputs.get(&bus.to_port) {
                                    if !pts.is_empty()
                                        && infer_input_info(&prepared[ti].tile, pts).entry_dir
                                            == Dir::East
                                    {
                                        if pts[0].1 + prepared[ti].spec.y_offset >= 0 {
                                            west_vctl_y0 += 1;
                                        } else {
                                            west_vctl_neg += pts.len() as i32;
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(&fi) = name_map.get(bus.from_inst.as_str()) {
                            if col_set.contains(&fi) {
                                if let Some(pts) = prepared[fi].tile.outputs.get(&bus.from_port) {
                                    if !pts.is_empty()
                                        && pts[0].1 + prepared[fi].spec.y_offset >= 0
                                        && infer_output_dir(
                                            &prepared[fi].tile,
                                            pts,
                                            (prepared[fi].local_min, prepared[fi].local_max),
                                        ) == Dir::East
                                    {
                                        east_vctl_y0 += pts.len() as i32;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if let Some(&ti) = name_map.get(bus.to_inst.as_str()) {
                        if col_set.contains(&ti)
                            && !fan_bus_set.contains(&bi)
                            && !local_dir_set.contains(&bi)
                        {
                            let pts = &prepared[ti].tile.inputs[&bus.to_port];
                            let d = infer_input_info(&prepared[ti].tile, pts).entry_dir;
                            if d == Dir::West {
                                east_ports.insert((ti, bus.to_port.clone()));
                            } else {
                                west_ports.insert((ti, bus.to_port.clone()));
                            }
                        }
                    }
                    if let Some(&fi) = name_map.get(bus.from_inst.as_str()) {
                        if col_set.contains(&fi)
                            && !coll_bus_set.contains(&bi)
                            && !local_dir_set.contains(&bi)
                        {
                            east_ports.insert((fi, bus.from_port.clone()));
                        }
                    }
                }
                let vctl_pad = if west_vctl_y0 > 0 {
                    2 * west_vctl_y0 + 3
                } else if west_vctl_neg >= 8 && f_list.is_empty() {
                    12
                } else {
                    0
                };
                let col_west_pad = if f_list.len() >= 2 {
                    // Dual West fanout trunks: `x_outer = col_min_x - 32`, `x_inner = col_min_x - 16`,
                    // crossing spans `[x_inner - 10 ..= x_inner + 11]`, jog at `col_min_x - 3`!
                    (35 + 3 * (west_ports.len() as i32)).max(35)
                } else if f_list.len() == 1 {
                    (6 + 3 * (west_ports.len() as i32) + vctl_pad).max(8)
                } else {
                    (4 + 3 * (west_ports.len() as i32) + vctl_pad).max(6)
                };
                let mut east_fanout_ports: BTreeSet<(usize, String)> = BTreeSet::new();
                let mut east_port_uses: BTreeMap<(usize, String), usize> = BTreeMap::new();
                let mut adj_fan_bus_set: BTreeSet<usize> = BTreeSet::new();
                let mut non_adj_fan_bus_set: BTreeSet<usize> = BTreeSet::new();
                for f in &directed.fanouts {
                    if f.adjacent_src {
                        adj_fan_bus_set.extend(f.bus_idxs.iter().copied());
                    } else {
                        non_adj_fan_bus_set.extend(f.bus_idxs.iter().copied());
                        if col_set.contains(&f.fi) {
                            let cnt = east_port_uses
                                .entry((f.fi, f.from_port.clone()))
                                .or_insert(0);
                            *cnt += 1;
                            if *cnt >= 2 {
                                east_fanout_ports.insert((f.fi, f.from_port.clone()));
                            }
                        }
                    }
                }
                for (bi, bus) in buses.iter().enumerate() {
                    if bus.mode == BusRouteMode::VerticalControl {
                        continue;
                    }
                    if let Some(&fi) = name_map.get(bus.from_inst.as_str()) {
                        if col_set.contains(&fi)
                            && !coll_bus_set.contains(&bi)
                            && !local_dir_set.contains(&bi)
                            && !adj_fan_bus_set.contains(&bi)
                            && !non_adj_fan_bus_set.contains(&bi)
                        {
                            let cnt = east_port_uses
                                .entry((fi, bus.from_port.clone()))
                                .or_insert(0);
                            *cnt += 1;
                            if *cnt >= 2 {
                                east_fanout_ports.insert((fi, bus.from_port.clone()));
                            }
                        }
                    }
                }
                let east_vctl_pad = if east_vctl_y0 >= 4 {
                    22
                } else if east_vctl_y0 > 0 && !east_ports.is_empty() {
                    10
                } else {
                    0
                };
                // Account for extra fanout taps beyond 2 on the same East port (4 blocks per extra tap).
                let east_fanout_extra: i32 = east_port_uses
                    .values()
                    .filter(|&&c| c > 2)
                    .map(|&c| ((c - 2) as i32) * 4)
                    .sum();
                let col_east_pad = if !c_list.is_empty() {
                    (7 + 3 * (east_ports.len() as i32) + east_vctl_pad).max(9)
                } else if !east_fanout_ports.is_empty() || east_ports.len() >= 2 {
                    (16 + 4 * (east_ports.len() as i32) + east_fanout_extra + east_vctl_pad).max(20)
                } else {
                    (5 + 3 * (east_ports.len() as i32) + east_vctl_pad).max(7)
                };
                // A high fan-in writeback collector needs room for the
                // incoming data lane even if its control pins face east.
                let many_returns = buses.iter().filter(|b| b.mode == BusRouteMode::WireOr
                    && col_set.contains(&name_map[b.to_inst.as_str()])).count() >= 4;
                let extra = if reserve && many_returns {
                    (12 - vctl_pad).max(0)
                } else { 0 };
                let col_west_pad = (col_west_pad * padding + 99) / 100 + extra;
                let col_east_pad = (col_east_pad * padding + 99) / 100;
                col_west_pads.push(col_west_pad);
                col_east_pads.push(col_east_pad);
                let col_start_x = cursor_x + col_west_pad;

                // Determine per-pair sibling Z-gaps: tight `5` normally, `12` between two siblings
                // that BOTH participate in dual West fanout trunks so `even_odd_bus_cross` fits cleanly!
                let mut f_sorted = f_list.clone();
                f_sorted.sort_by_key(|&idx| {
                    let f = &directed.fanouts[idx];
                    (!f.adjacent_src, f.bus_idxs.len(), idx)
                });
                let is_dual_member = |m: usize| -> bool {
                    if f_sorted.len() < 2 {
                        return false;
                    }
                    let in_0 = directed.fanouts[f_sorted[0]]
                        .bus_idxs
                        .iter()
                        .any(|&bi| name_map.get(buses[bi].to_inst.as_str()) == Some(&m));
                    let in_1 = directed.fanouts[f_sorted[1]]
                        .bus_idxs
                        .iter()
                        .any(|&bi| name_map.get(buses[bi].to_inst.as_str()) == Some(&m));
                    in_0 && in_1
                };
                let mut gaps: Vec<i32> = Vec::with_capacity(col_macros.len().saturating_sub(1));
                for pair in col_macros.windows(2) {
                    if is_dual_member(pair[0]) && is_dual_member(pair[1]) {
                        gaps.push(12);
                    } else {
                        gaps.push(5);
                    }
                }

                // Stack macros in this column along Z.
                // - If this column has folded North banks and/or pulled South sinks alongside a
                //   primary macro `p`, anchor `p` first (preserving direct-input Z alignment!) and
                //   stack folded banks strictly North of `p` and pulled sinks strictly South of `p`.
                // - Otherwise stack top-to-bottom centered at Z=0 (or aligned to local_direct input).
                let has_folded = col_macros
                    .iter()
                    .any(|m| folded_north_banks.contains(m) || pulled_south_sinks.contains(m));
                if has_folded && col_macros.len() >= 2 {
                    let norths: Vec<usize> = col_macros
                        .iter()
                        .copied()
                        .filter(|m| folded_north_banks.contains(m))
                        .collect();
                    let souths: Vec<usize> = col_macros
                        .iter()
                        .copied()
                        .filter(|m| pulled_south_sinks.contains(m))
                        .collect();
                    let primaries: Vec<usize> = col_macros
                        .iter()
                        .copied()
                        .filter(|m| {
                            !folded_north_banks.contains(m) && !pulled_south_sinks.contains(m)
                        })
                        .collect();

                    let prim_total_z: i32 = primaries
                        .iter()
                        .map(|&i| prepared[i].dims().2)
                        .sum::<i32>()
                        + 5 * (primaries.len().saturating_sub(1) as i32);
                    let mut p_cursor_z = -prim_total_z / 2;
                    if primaries.len() == 1 && c_idx > 0 {
                        let m_idx = primaries[0];
                        if let Some(&b_idx) = directed.local_direct.iter().find(|&&bi| {
                            name_map.get(buses[bi].to_inst.as_str()) == Some(&m_idx)
                        }) {
                            let fi = name_map[buses[b_idx].from_inst.as_str()];
                            let src_local_z =
                                prepared[fi].tile.outputs[&buses[b_idx].from_port][0].2;
                            let dst_local_z =
                                prepared[m_idx].tile.inputs[&buses[b_idx].to_port][0].2;
                            let src_world_z = origins[fi].2 + src_local_z;
                            let desired_oz = src_world_z - dst_local_z;
                            p_cursor_z = desired_oz + prepared[m_idx].local_min.2;
                        }
                    }

                    let mut col_max_x = col_start_x;
                    let mut prim_min_z = i32::MAX;
                    let mut prim_max_z = i32::MIN;
                    let mut row_cursor = 0usize;
                    for &i in &primaries {
                        let m = &prepared[i];
                        let ox = col_start_x - m.local_min.0;
                        let oz = p_cursor_z - m.local_min.2;
                        let oy = m.spec.y_offset;
                        let orig = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 3);
                        origins[i] = orig;
                        rows[i] = row_cursor;
                        row_cursor += 1;
                        cols[i] = c_idx;
                        let aabb = world_aabb(m, orig);
                        placed_boxes.push(aabb);
                        col_max_x = col_max_x.max(aabb.1 .0);
                        prim_min_z = prim_min_z.min(aabb.0 .2);
                        prim_max_z = prim_max_z.max(aabb.1 .2);
                        p_cursor_z = aabb.1 .2 + 5;
                    }
                    // Stack folded North banks strictly North of `prim_min_z`.
                    let mut n_ceil_z = if prim_min_z == i32::MAX {
                        -6
                    } else {
                        prim_min_z - 6
                    };
                    for &i in &norths {
                        let m = &prepared[i];
                        let ox = col_start_x - m.local_min.0;
                        let oz = n_ceil_z - m.local_max.2;
                        let oy = m.spec.y_offset;
                        let orig = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 3);
                        origins[i] = orig;
                        rows[i] = row_cursor;
                        row_cursor += 1;
                        cols[i] = c_idx;
                        let aabb = world_aabb(m, orig);
                        placed_boxes.push(aabb);
                        col_max_x = col_max_x.max(aabb.1 .0);
                        n_ceil_z = aabb.0 .2 - 6;
                    }
                    // Stack pulled South sinks strictly South of `prim_max_z`.
                    let mut s_floor_z = if prim_max_z == i32::MIN {
                        6
                    } else {
                        prim_max_z + 6
                    };
                    for &i in &souths {
                        let m = &prepared[i];
                        let ox = col_start_x - m.local_min.0;
                        let oz = s_floor_z - m.local_min.2;
                        let oy = m.spec.y_offset;
                        let orig = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 3);
                        origins[i] = orig;
                        rows[i] = row_cursor;
                        row_cursor += 1;
                        cols[i] = c_idx;
                        let aabb = world_aabb(m, orig);
                        placed_boxes.push(aabb);
                        col_max_x = col_max_x.max(aabb.1 .0);
                        s_floor_z = aabb.1 .2 + 6;
                    }
                    cursor_x = col_max_x + col_east_pad;
                    continue;
                }

                let total_z: i32 = col_macros
                    .iter()
                    .map(|&i| prepared[i].dims().2)
                    .sum::<i32>()
                    + gaps.iter().sum::<i32>();
                let mut cursor_z = -total_z / 2;
                if col_macros.len() == 1 && c_idx > 0 {
                    let m_idx = col_macros[0];
                    if let Some(&b_idx) = directed.local_direct.iter().find(|&&bi| {
                        name_map.get(buses[bi].to_inst.as_str()) == Some(&m_idx)
                    }) {
                        let fi = name_map[buses[b_idx].from_inst.as_str()];
                        let src_local_z = prepared[fi].tile.outputs[&buses[b_idx].from_port][0].2;
                        let dst_local_z = prepared[m_idx].tile.inputs[&buses[b_idx].to_port][0].2;
                        let src_world_z = origins[fi].2 + src_local_z;
                        // If source macro has an East-entering input South of `src_local_z`
                        // (e.g. `rf.east_data()`), offset North by 8 so we don't block it!
                        let src_has_east_in_south = buses.iter().any(|ob| {
                            ob.mode != BusRouteMode::VerticalControl
                                && name_map.get(ob.to_inst.as_str()) == Some(&fi)
                                && prepared[fi].tile.inputs.get(&ob.to_port).is_some_and(|pts| {
                                    !pts.is_empty()
                                        && infer_input_info(&prepared[fi].tile, pts).entry_dir
                                            == Dir::West
                                        && pts[0].2 > src_local_z
                                })
                        });
                        let target_pin_z = if src_has_east_in_south {
                            src_world_z - 10
                        } else {
                            src_world_z
                        };
                        let desired_oz = target_pin_z - dst_local_z;
                        cursor_z = desired_oz + prepared[m_idx].local_min.2;
                    }
                }

                let mut col_max_x = col_start_x;
                for (r_idx, &i) in col_macros.iter().enumerate() {
                    let m = &prepared[i];
                    let ox = col_start_x - m.local_min.0;
                    let oz = cursor_z - m.local_min.2;
                    let oy = m.spec.y_offset;
                    let orig = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 3);
                    origins[i] = orig;
                    rows[i] = r_idx;
                    cols[i] = c_idx;
                    let aabb = world_aabb(m, orig);
                    placed_boxes.push(aabb);
                    col_max_x = col_max_x.max(aabb.1 .0);
                    if let Some(&g) = gaps.get(r_idx) {
                        cursor_z = aabb.1 .2 + g;
                    }
                }
                cursor_x = col_max_x + col_east_pad;
            }

            // General Short-Consumer Slide-Back & Downstream Column Pull-West:
            // Slide any macro in column `c` whose primary multi-bit input comes from a narrow
            // macro in column `c - 1` into the open East pocket behind that producer, then pull
            // columns `c + 1..` West whenever column `c`'s rightmost X shrinks!
            let mut aabbs: Vec<(Point, Point)> =
                (0..n).map(|i| world_aabb(&prepared[i], origins[i])).collect();
            slide_back_short_consumers(
                prepared,
                buses,
                &name_map,
                &columns,
                &directed,
                &col_west_pads,
                &col_east_pads,
                &mut origins,
                &mut aabbs,
                &cols,
            );

            if align {
                density::align(&columns, prepared, buses, &name_map, &mut origins, &mut aabbs);
            }
            // Place extracted cavity/feedback macros using voxel-exact 3D free-cavity scanning!
            let mut cavity_forced_side: BTreeMap<usize, ChannelSide> = BTreeMap::new();
            if !cavity_macros.is_empty() {
                let mut placed_mask = vec![true; n];
                for &(m_idx, _) in &cavity_macros {
                    placed_mask[m_idx] = false;
                }
                for (next_col_id, &(m_idx, c_target)) in (columns.len()..).zip(&cavity_macros) {
                    // Short corridors leave less headroom for the return bus.
                    // Also explore the upstream pocket for feedback sources.
                    let c_target = if padding < 100 && c_target > 1 {
                        c_target - 1
                    } else { c_target };
                    let (orig, side) = place_in_voxel_cavity(
                        m_idx,
                        c_target,
                        prepared,
                        buses,
                        &name_map,
                        &columns,
                        &directed,
                        &placed_mask,
                        &origins,
                        &aabbs,
                    );
                    origins[m_idx] = orig;
                    aabbs[m_idx] = world_aabb(&prepared[m_idx], orig);
                    rows[m_idx] = 0;
                    cols[m_idx] = next_col_id;
                    placed_mask[m_idx] = true;
                    cavity_forced_side.insert(m_idx, side);
                }
            }

            // Stash final directed networks and compute per-column X spans.
            let final_directed = directed;
            let mut col_x_span = vec![(0, 0); n];
            let mut by_col: BTreeMap<usize, (i32, i32)> = BTreeMap::new();
            for i in 0..n {
                if prepared[i].spec.fixed_origin.is_some() {
                    continue;
                }
                let (mn, mx) = aabbs[i];
                by_col
                    .entry(cols[i])
                    .and_modify(|e| {
                        e.0 = e.0.min(mn.0);
                        e.1 = e.1.max(mx.0);
                    })
                    .or_insert((mn.0, mx.0));
            }
            for i in 0..n {
                if prepared[i].spec.fixed_origin.is_some() {
                    col_x_span[i] = (aabbs[i].0 .0, aabbs[i].1 .0);
                } else {
                    col_x_span[i] = by_col[&cols[i]];
                }
            }
            return CandidatePlacement {
                kind,
                origins,
                aabbs,
                rows,
                cols,
                col_x_span,
                mid_z_band,
                directed: final_directed,
                cavity_forced_side,
            };
        }
    }

    let aabbs: Vec<(Point, Point)> = (0..n).map(|i| world_aabb(&prepared[i], origins[i])).collect();

    // Compute unified X span per column (for compact grid topologies) or per macro (for others).
    let mut col_x_span = vec![(0, 0); n];
    if kind.is_compact_grid() {
        let mut by_col: BTreeMap<usize, (i32, i32)> = BTreeMap::new();
        for i in 0..n {
            if prepared[i].spec.fixed_origin.is_some() {
                continue;
            }
            let (mn, mx) = aabbs[i];
            by_col
                .entry(cols[i])
                .and_modify(|e| {
                    e.0 = e.0.min(mn.0);
                    e.1 = e.1.max(mx.0);
                })
                .or_insert((mn.0, mx.0));
        }
        for i in 0..n {
            if prepared[i].spec.fixed_origin.is_some() {
                col_x_span[i] = (aabbs[i].0 .0, aabbs[i].1 .0);
            } else {
                col_x_span[i] = by_col[&cols[i]];
            }
        }
    } else {
        for i in 0..n {
            col_x_span[i] = (aabbs[i].0 .0, aabbs[i].1 .0);
        }
    }

    CandidatePlacement {
        kind,
        origins,
        aabbs,
        rows,
        cols,
        col_x_span,
        mid_z_band,
        directed: DirectedNetAnalysis::default(),
        cavity_forced_side: BTreeMap::new(),
    }
}

/// Connectivity-driven 2D column folding for `TopologyKind::Compact2DCavityGrid`:
///   A) Pull compact single-input pure-sink macros into `c_src + 1` (e.g. output latches).
///   B) Extract strongly backward-looping control/feedback macros for voxel-exact 3D cavity packing.
///   C) Fold trailing return-heavy wide memory banks into `c_dst - 1` when Z budget allows.
fn fold_columns_for_cavity_grid(
    prepared: &[PreparedMacro],
    buses: &[BusNetSpec],
    name_map: &BTreeMap<&str, usize>,
    columns: &mut Vec<Vec<usize>>,
    cavity_macros: &mut Vec<(usize, usize)>,
    folded_north_banks: &mut BTreeSet<usize>,
    pulled_south_sinks: &mut BTreeSet<usize>,
) {
    let n = prepared.len();
    let mut col_of = vec![usize::MAX; n];
    for (c, col) in columns.iter().enumerate() {
        for &m in col {
            col_of[m] = c;
        }
    }
    let init_directed = analyze_directed_networks(prepared, name_map, buses, &col_of);
    let mut dual_fan_cols: BTreeSet<usize> = BTreeSet::new();
    let mut fan_cnt: BTreeMap<usize, usize> = BTreeMap::new();
    for f in &init_directed.fanouts {
        let e = fan_cnt.entry(f.c_dst).or_insert(0);
        *e += 1;
        if *e >= 2 {
            dual_fan_cols.insert(f.c_dst);
        }
    }

    let bus_width = |bus: &BusNetSpec| -> usize {
        let fi = name_map[bus.from_inst.as_str()];
        let ti = name_map[bus.to_inst.as_str()];
        let sl = prepared[fi].tile.outputs[&bus.from_port].len();
        let dl = prepared[ti].tile.inputs[&bus.to_port].len();
        bus.resolve_ranges(sl, dl)
            .map(|(sw, dw)| sw.max(dw))
            .unwrap_or(1)
    };

    // Transform A: Extract compact single-input pure-sink macros for cavity placement directly
    // beside their producer's South/North face (e.g. output latches tucked next to RF without
    // crowding the next column's West corridor!).
    let mut sink_extracts: Vec<(usize, usize, usize)> = Vec::new(); // (m, from_c, c_src)
    for c in 2..columns.len() {
        for &m in &columns[c] {
            if prepared[m].spec.fixed_origin.is_some() {
                continue;
            }
            let (dx, _, dz) = prepared[m].dims();
            if dx > 24 || dz > 24 || dx * dz > 400 {
                continue;
            }
            let mut in_srcs: Vec<usize> = Vec::new();
            let mut has_out = false;
            let mut has_wor_in = false;
            for bus in buses {
                if bus.mode == BusRouteMode::VerticalControl {
                    continue;
                }
                let fi = name_map[bus.from_inst.as_str()];
                let ti = name_map[bus.to_inst.as_str()];
                if fi == m {
                    has_out = true;
                }
                if ti == m {
                    if bus.mode == BusRouteMode::WireOr {
                        has_wor_in = true;
                    }
                    in_srcs.push(fi);
                }
            }
            if has_out || has_wor_in || in_srcs.len() != 1 {
                continue;
            }
            let src = in_srcs[0];
            let c_src = col_of[src];
            if c_src == usize::MAX || c_src + 1 >= c {
                continue;
            }
            let (sdx, _, _) = prepared[src].dims();
            if sdx >= dx + 24 {
                sink_extracts.push((m, c, c_src));
            } else if !dual_fan_cols.contains(&(c_src + 1)) {
                sink_extracts.push((m, c, c_src + 1));
            }
        }
    }
    for (m, from_c, c_target) in sink_extracts {
        columns[from_c].retain(|&x| x != m);
        col_of[m] = usize::MAX;
        cavity_macros.push((m, c_target));
        let _ = &pulled_south_sinks;
    }

    // Transform B: Extract strongly backward-looping feedback/control macros for voxel-exact cavity packing.
    // Exclude macros that belong to a >=3-member shared column collector or dual West fanout column,
    // and require at least one non-WireOr backward feedback bus (`DirectChannel` / `AutoCross` -> `ct <= c - 2`)
    // so shared execution banks stay intact while loop controllers relocate cleanly!
    let mut big_coll_macros: BTreeSet<usize> = BTreeSet::new();
    for coll in &init_directed.collectors {
        if coll.bus_idxs.len() >= 3 {
            for &bi in &coll.bus_idxs {
                big_coll_macros.insert(name_map[buses[bi].from_inst.as_str()]);
            }
        }
    }
    let mut extracted: Vec<(usize, usize, usize)> = Vec::new(); // (m, from_c, c_target)
    for c in 2..columns.len() {
        if dual_fan_cols.contains(&c) {
            continue;
        }
        for &m in &columns[c] {
            if prepared[m].spec.fixed_origin.is_some()
                || pulled_south_sinks.contains(&m)
                || big_coll_macros.contains(&m)
            {
                continue;
            }
            let (dx, _, dz) = prepared[m].dims();
            if dx > 100 || dz > 140 {
                continue;
            }
            let mut back_out_bits = 0u64;
            let mut has_non_wor_back_out = false;
            let mut long_in_bits = 0u64;
            let mut local_bits = 0u64;
            let mut wor_in_cnt = 0usize;
            let mut col_w_sum = 0u64;
            let mut w_sum = 0u64;
            for bus in buses {
                if bus.mode == BusRouteMode::VerticalControl {
                    continue;
                }
                let fi = name_map[bus.from_inst.as_str()];
                let ti = name_map[bus.to_inst.as_str()];
                if fi != m && ti != m {
                    continue;
                }
                let w = (bus_width(bus) as u64) * u64::from(bus.weight.max(1));
                if fi == m {
                    let ct = col_of[ti];
                    if ct != usize::MAX {
                        if ct + 2 <= c {
                            back_out_bits += w;
                            if bus.mode != BusRouteMode::WireOr {
                                has_non_wor_back_out = true;
                            }
                        } else {
                            local_bits += w;
                        }
                        col_w_sum += (ct as u64) * w;
                        w_sum += w;
                    }
                } else {
                    if bus.mode == BusRouteMode::WireOr {
                        wor_in_cnt += 1;
                    }
                    let cf = col_of[fi];
                    if cf != usize::MAX {
                        if cf + 2 <= c {
                            long_in_bits += w;
                        } else {
                            local_bits += w;
                        }
                        col_w_sum += (cf as u64) * w;
                        w_sum += w;
                    }
                }
            }
            if wor_in_cnt >= 2 || !has_non_wor_back_out || back_out_bits == 0 || w_sum == 0 {
                continue;
            }
            if back_out_bits + long_in_bits >= 2 * local_bits.max(1) {
                let avg = ((col_w_sum + w_sum / 2) / w_sum) as usize;
                let c_target = avg.clamp(1, c - 1);
                extracted.push((m, c, c_target));
            }
        }
    }
    for (m, from_c, c_target) in extracted {
        columns[from_c].retain(|&x| x != m);
        col_of[m] = usize::MAX;
        cavity_macros.push((m, c_target));
    }

    // Remove empty columns and remap column indices before Transform C.
    let mut old_to_new: Vec<usize> = vec![usize::MAX; columns.len()];
    let mut compacted: Vec<Vec<usize>> = Vec::with_capacity(columns.len());
    for (old_c, col) in columns.iter().enumerate() {
        if !col.is_empty() {
            old_to_new[old_c] = compacted.len();
            compacted.push(col.clone());
        }
    }
    *columns = compacted;
    for &mut (_, ref mut ct) in cavity_macros.iter_mut() {
        if *ct < old_to_new.len() && old_to_new[*ct] != usize::MAX {
            *ct = old_to_new[*ct];
        } else {
            *ct = (*ct).min(columns.len().saturating_sub(1));
        }
    }
    col_of.fill(usize::MAX);
    for (c, col) in columns.iter().enumerate() {
        for &m in col {
            col_of[m] = c;
        }
    }

    // Transform C: Fold trailing return-heavy wide bank(s) from the last column into `c_dst - 1`
    // when Z budget allows without significantly growing board Z height!
    if columns.len() >= 4 {
        let c_last = columns.len() - 1;
        let max_col_z: i32 = columns
            .iter()
            .map(|col| {
                col.iter().map(|&m| prepared[m].dims().2).sum::<i32>()
                    + 5 * (col.len().saturating_sub(1) as i32)
            })
            .max()
            .unwrap_or(0);
        let mut bank_moves: Vec<(usize, usize)> = Vec::new();
        for &m in &columns[c_last] {
            if prepared[m].spec.fixed_origin.is_some() {
                continue;
            }
            let (dx, _, dz) = prepared[m].dims();
            if dx < 80 {
                continue;
            }
            let mut out_bits = 0usize;
            let mut in_bits = 0usize;
            let mut widest_out_col: Option<(usize, usize)> = None; // (width, dst_col)
            for bus in buses {
                if bus.mode == BusRouteMode::VerticalControl {
                    continue;
                }
                let fi = name_map[bus.from_inst.as_str()];
                let ti = name_map[bus.to_inst.as_str()];
                let w = bus_width(bus);
                if fi == m {
                    out_bits += w;
                    let ct = col_of[ti];
                    if ct != usize::MAX && widest_out_col.is_none_or(|(bw, _)| w > bw) {
                        widest_out_col = Some((w, ct));
                    }
                } else if ti == m {
                    in_bits += w;
                }
            }
            let Some((_, c_dst)) = widest_out_col else {
                continue;
            };
            if c_dst < 2 || c_dst + 2 > c_last || out_bits < in_bits {
                continue;
            }
            let c_fold = c_dst - 1;
            let fold_col_z: i32 = columns[c_fold]
                .iter()
                .map(|&k| prepared[k].dims().2)
                .sum::<i32>()
                + 5 * (columns[c_fold].len().saturating_sub(1) as i32);
            if fold_col_z + dz + 8 <= max_col_z + 40 {
                bank_moves.push((m, c_fold));
            }
        }
        for (m, c_fold) in bank_moves {
            columns[c_last].retain(|&x| x != m);
            columns[c_fold].push(m);
            folded_north_banks.insert(m);
        }
        columns.retain(|col| !col.is_empty());
    }
}

/// Voxel-exact 3D free-cavity placement for an extracted feedback/side macro `m_idx` near
/// target column `c_target`: scans candidate `(ox, oz)` origins using actual `tile.build.cells`
/// (NOT just coarse AABBs!) with electrical clearance halo and pin escape verification!
#[allow(clippy::too_many_arguments)]
fn place_in_voxel_cavity(
    m_idx: usize,
    c_target: usize,
    prepared: &[PreparedMacro],
    buses: &[BusNetSpec],
    name_map: &BTreeMap<&str, usize>,
    columns: &[Vec<usize>],
    directed: &DirectedNetAnalysis,
    placed_mask: &[bool],
    origins: &[Point],
    aabbs: &[(Point, Point)],
) -> (Point, ChannelSide) {
    let m = &prepared[m_idx];
    let (dx, _, dz) = m.dims();
    let oy = m.spec.y_offset;
    let m_y_lo = m.local_min.1 + oy;
    let m_y_hi = m.local_max.1 + oy;

    // Collect `m`'s own occupied local `(x, z)` footprint cells.
    let m_xz: Vec<(i32, i32)> = {
        let mut set: BTreeSet<(i32, i32)> = BTreeSet::new();
        for &(lx, _, lz) in m.tile.build.cells.keys() {
            set.insert((lx, lz));
        }
        set.into_iter().collect()
    };

    // Build exact inflated `(x, z)` occupancy set from ALL placed macros' actual cells overlapping
    // `[m_y_lo - 2 ..= m_y_hi + 2]` (halo = 4 blocks in X/Z for clean electrical + VCTL clearance!).
    let mut occ_xz: HashSet<(i32, i32)> = HashSet::new();
    let mut board_min_x = i32::MAX;
    let mut board_max_x = i32::MIN;
    let mut board_min_z = i32::MAX;
    let mut board_max_z = i32::MIN;
    for (k, &is_placed) in placed_mask.iter().enumerate() {
        if !is_placed {
            continue;
        }
        let (mn, mx) = aabbs[k];
        board_min_x = board_min_x.min(mn.0);
        board_max_x = board_max_x.max(mx.0);
        board_min_z = board_min_z.min(mn.2);
        board_max_z = board_max_z.max(mx.2);
        if mx.1 < m_y_lo - 2 || mn.1 > m_y_hi + 2 {
            continue;
        }
        let ok = origins[k];
        let mut k_xz: HashSet<(i32, i32)> = HashSet::new();
        for &(lx, ly, lz) in prepared[k].tile.build.cells.keys() {
            let wy = ly + ok.1;
            if wy >= m_y_lo - 2 && wy <= m_y_hi + 2 {
                k_xz.insert((lx + ok.0, lz + ok.2));
            }
        }
        for (wx, wz) in k_xz {
            for ddx in -4..=4 {
                for ddz in -4..=4 {
                    occ_xz.insert((wx + ddx, wz + ddz));
                }
            }
        }
    }

    // Reserve active column spine X corridors (West trunks / East collectors) so the cavity macro
    // never drops on top of a column collector or fanout trunk!
    let mut forbidden_x_bands: Vec<(i32, i32)> = Vec::new();
    for coll in &directed.collectors {
        if let Some(&first_m) = columns.get(coll.c_src).and_then(|c| c.first()) {
            if placed_mask[first_m] {
                let cx_max = columns[coll.c_src]
                    .iter()
                    .filter(|&&k| placed_mask[k])
                    .map(|&k| aabbs[k].1 .0)
                    .max()
                    .unwrap_or(0);
                forbidden_x_bands.push((cx_max - 1, cx_max + 12));
            }
        }
    }
    for f in &directed.fanouts {
        if let Some(&first_m) = columns.get(f.c_dst).and_then(|c| c.first()) {
            if placed_mask[first_m] {
                let cx_min = columns[f.c_dst]
                    .iter()
                    .filter(|&&k| placed_mask[k])
                    .map(|&k| aabbs[k].0 .0)
                    .min()
                    .unwrap_or(0);
                forbidden_x_bands.push((cx_min - 36, cx_min + 2));
            }
        }
    }
    // Also reserve West Wire-OR hub landing corridors so a cavity macro's East outputs leave
    // >= 26 blocks of bridge-to-bridge crossing spacing before any downstream Wire-OR hub!
    for (c_idx, col) in columns.iter().enumerate() {
        if c_idx == 0 {
            continue;
        }
        let has_wor_west = col.iter().any(|&k| {
            placed_mask[k]
                && buses.iter().any(|b| {
                    b.mode == BusRouteMode::WireOr && name_map[b.to_inst.as_str()] == k
                })
        });
        if has_wor_west {
            let cx_min = col
                .iter()
                .filter(|&&k| placed_mask[k])
                .map(|&k| aabbs[k].0 .0)
                .min()
                .unwrap_or(0);
            forbidden_x_bands.push((cx_min - 10, cx_min + 2));
        }
    }

    // Gather `m`'s channel input/output local pin offsets and neighbor world pin coordinates.
    let mut in_local_zs: Vec<i32> = Vec::new();
    let mut out_local_zs: Vec<i32> = Vec::new();
    let mut neighbor_anchors: Vec<(i32, i32, i32, i32, u64)> = Vec::new(); // (local_x, local_z, nb_x, nb_z, weight)
    for bus in buses {
        let fi = name_map[bus.from_inst.as_str()];
        let ti = name_map[bus.to_inst.as_str()];
        if fi != m_idx && ti != m_idx {
            continue;
        }
        let spts = &prepared[fi].tile.outputs[&bus.from_port];
        let dpts = &prepared[ti].tile.inputs[&bus.to_port];
        let w = bus
            .resolve_ranges(spts.len(), dpts.len())
            .map(|(sw, dw)| sw.max(dw) as u64)
            .unwrap_or(1)
            * u64::from(bus.weight.max(1));
        if fi == m_idx {
            let lp = spts[bus.src_offset];
            if bus.mode != BusRouteMode::VerticalControl {
                out_local_zs.push(lp.2);
            }
            if placed_mask[ti] {
                let dp = dpts[bus.dst_offset];
                neighbor_anchors.push((lp.0, lp.2, origins[ti].0 + dp.0, origins[ti].2 + dp.2, w));
            }
        } else {
            let lp = dpts[bus.dst_offset];
            if bus.mode != BusRouteMode::VerticalControl {
                in_local_zs.push(lp.2);
            }
            if placed_mask[fi] {
                let sp = spts[bus.src_offset];
                neighbor_anchors.push((lp.0, lp.2, origins[fi].0 + sp.0, origins[fi].2 + sp.2, w));
            }
        }
    }

    // Determine search window centered on target column `c_target`.
    // Stay strictly INSIDE the narrowest active East-outputting macro's X span in `c_target`
    // (when wide enough for `m`) so we never sit inside a macro's East channel/vctl escape alley!
    let target_col = columns
        .get(c_target)
        .filter(|c| !c.is_empty())
        .or_else(|| columns.first());
    let (tgt_x_lo, tgt_x_hi) = if let Some(col) = target_col {
        let lo = col
            .iter()
            .filter(|&&k| placed_mask[k])
            .map(|&k| aabbs[k].0 .0)
            .min()
            .unwrap_or(board_min_x);
        let max_hi = col
            .iter()
            .filter(|&&k| placed_mask[k])
            .map(|&k| aabbs[k].1 .0)
            .max()
            .unwrap_or(board_max_x);
        let narrow_hi = col
            .iter()
            .filter(|&&k| placed_mask[k] && aabbs[k].1 .0 - lo + 1 >= dx + 20)
            .map(|&k| aabbs[k].1 .0)
            .min()
            .unwrap_or(max_hi);
        let x_lo = lo + 14;
        let x_hi = (narrow_hi - dx - 2).max(x_lo);
        (x_lo, x_hi)
    } else {
        (board_min_x, board_max_x)
    };

    // Also mark East channel / `y >= 0` East vctl escape corridors of any placed macro whose
    // East edge lies strictly inside `[tgt_x_lo .. tgt_x_hi + dx]` so cavity macros never block them!
    let mut east_corridor_rects: Vec<(i32, i32, i32, i32)> = Vec::new(); // (x0, x1, z0, z1)
    let mut col_max_x_by_col: HashMap<usize, i32> = HashMap::new();
    for (c_idx, col) in columns.iter().enumerate() {
        let cmx = col
            .iter()
            .filter(|&&k| placed_mask[k])
            .map(|&k| aabbs[k].1 .0)
            .max()
            .unwrap_or(board_min_x);
        col_max_x_by_col.insert(c_idx, cmx);
    }
    let mut macro_col_idx: HashMap<usize, usize> = HashMap::new();
    for (c_idx, col) in columns.iter().enumerate() {
        for &k in col {
            macro_col_idx.insert(k, c_idx);
        }
    }
    for (k, &is_placed) in placed_mask.iter().enumerate() {
        if !is_placed {
            continue;
        }
        let mut east_out_ports: BTreeSet<&str> = BTreeSet::new();
        let mut east_out_cnt = 0usize;
        for b in buses {
            if b.mode != BusRouteMode::VerticalControl && name_map[b.from_inst.as_str()] == k {
                east_out_cnt += 1;
                east_out_ports.insert(b.from_port.as_str());
            }
        }
        if east_out_cnt > 0 {
            let mx = aabbs[k].1 .0;
            let z_hi_rect = if east_out_cnt >= 2 {
                board_max_z
            } else {
                aabbs[k].1 .2 + 4
            };
            east_corridor_rects.push((mx + 1, mx + 38, aabbs[k].0 .2 - 4, z_hi_rect));
            // Reserve horizontal fanout-trunk runway across the full column X span at each output pin Z!
            let col_mx = macro_col_idx
                .get(&k)
                .and_then(|c| col_max_x_by_col.get(c))
                .copied()
                .unwrap_or(mx)
                .max(mx);
            if col_mx > mx {
                for port in east_out_ports {
                    if let Some(pts) = prepared[k].tile.outputs.get(port) {
                        if !pts.is_empty() {
                            let py_lo = pts.iter().map(|p| p.1 + origins[k].1).min().unwrap_or(0);
                            let py_hi = pts.iter().map(|p| p.1 + origins[k].1).max().unwrap_or(0);
                            if py_hi >= m_y_lo - 2 && py_lo <= m_y_hi + 2 {
                                let pz = pts[0].2 + origins[k].2;
                                east_corridor_rects.push((mx + 1, col_mx + 32, pz - 4, pz + 4));
                            }
                        }
                    }
                }
            }
        }
    }

    let mut best: Option<(i64, Point, ChannelSide)> = None;
    let search_ranges = [
        (tgt_x_lo, tgt_x_hi, board_min_z, board_max_z - dz + 1),
        (
            board_min_x + 18,
            (board_max_x - dx + 1).max(board_min_x + 18),
            board_min_z - dz - 8,
            board_max_z + 8,
        ),
    ];

    let west_stub_need = if in_local_zs.len() >= 3 {
        36
    } else if in_local_zs.len() == 2 {
        22
    } else {
        (in_local_zs.len() as i32) * 3 + 6
    };
    let east_stub_need = if out_local_zs.len() >= 2 {
        24
    } else {
        (out_local_zs.len() as i32) * 3 + 6
    };

    for (pass_idx, &(x_lo, x_hi, z_lo, z_hi)) in search_ranges.iter().enumerate() {
        if pass_idx > 0 && best.is_some() {
            break;
        }
        let step = 4;
        let mut min_x = x_lo;
        while min_x <= x_hi {
            let max_x = min_x + dx - 1;
            // Ensure neither the macro nor its West/East stub corridors overlap a reserved column spine.
            let hits_spine = forbidden_x_bands.iter().any(|&(blo, bhi)| {
                max_x + east_stub_need >= blo && min_x - west_stub_need <= bhi
            });
            if !hits_spine {
                let mut min_z = z_lo;
                while min_z <= z_hi {
                    let max_z = min_z + dz - 1;
                    let ox = min_x - m.local_min.0;
                    let oz = min_z - m.local_min.2;

                    // 1. Voxel-exact clearance check against all placed macros' inflated cells
                    //    and East escape corridors of placed macros.
                    let hits_east_corr = east_corridor_rects.iter().any(|&(x0, x1, z0, z1)| {
                        max_x + east_stub_need >= x0
                            && min_x - west_stub_need <= x1
                            && max_z >= z0
                            && min_z <= z1
                    });
                    let voxel_ok = !hits_east_corr
                        && m_xz
                            .iter()
                            .all(|&(lx, lz)| !occ_xz.contains(&(ox + lx, oz + lz)));
                    if voxel_ok {
                        // 2. Check West/East channel pin escape corridors to the South or North edge
                        //    against BOTH voxel occupancy AND placed macro AABBs (so stub X columns
                        //    never detour across another macro's body or channel corridor!).
                        let go_south = (min_z + max_z) / 2 >= (board_min_z + board_max_z) / 2;
                        let z_ray_end = if go_south { board_max_z } else { board_min_z };
                        let mut escape_ok = true;
                        let ray_hits_placed_aabb = |sx_lo: i32, sx_hi: i32, r0: i32, r1: i32| -> bool {
                            (0..prepared.len()).any(|k| {
                                if !placed_mask[k] {
                                    return false;
                                }
                                let (mn, mx) = aabbs[k];
                                if mx.1 < m_y_lo - 2 || mn.1 > m_y_hi + 2 {
                                    return false;
                                }
                                sx_hi >= mn.0 - 2
                                    && sx_lo <= mx.0 + 2
                                    && r1 >= mn.2 - 2
                                    && r0 <= mx.2 + 2
                            })
                        };
                        for &lz in &in_local_zs {
                            let wz = oz + lz;
                            let sx = min_x - 3;
                            let (r0, r1) = (wz.min(z_ray_end), wz.max(z_ray_end));
                            if ray_hits_placed_aabb(min_x - west_stub_need, sx, r0, r1) {
                                escape_ok = false;
                                break;
                            }
                            let mut rz = r0;
                            while rz <= r1 {
                                if occ_xz.contains(&(sx, rz)) {
                                    escape_ok = false;
                                    break;
                                }
                                rz += 2;
                            }
                            if !escape_ok {
                                break;
                            }
                        }
                        if escape_ok {
                            for &lz in &out_local_zs {
                                let wz = oz + lz;
                                let sx = max_x + 3;
                                let (r0, r1) = (wz.min(z_ray_end), wz.max(z_ray_end));
                                if ray_hits_placed_aabb(sx, max_x + east_stub_need, r0, r1) {
                                    escape_ok = false;
                                    break;
                                }
                                let mut rz = r0;
                                while rz <= r1 {
                                    if occ_xz.contains(&(sx, rz)) {
                                        escape_ok = false;
                                        break;
                                    }
                                    rz += 2;
                                }
                                if !escape_ok {
                                    break;
                                }
                            }
                        }
                        if escape_ok {
                            // 3. Score candidate by bit-weighted HPWL + board expansion + mild AABB overlap tie-breaker.
                            let mut hpwl = 0i64;
                            for &(lx, lz, nx, nz, w) in &neighbor_anchors {
                                let d = (ox + lx - nx).abs() + (oz + lz - nz).abs();
                                hpwl += (d as i64) * (w as i64);
                            }
                            let x_exp = (board_min_x - min_x).max(0) + (max_x - board_max_x).max(0);
                            let z_exp = (board_min_z - min_z).max(0) + (max_z - board_max_z).max(0);
                            let cand_aabb = ((min_x, m_y_lo, min_z), (max_x, m_y_hi, max_z));
                            let aabb_ov = (0..prepared.len())
                                .filter(|&k| placed_mask[k])
                                .any(|k| boxes_overlap_padded(cand_aabb, aabbs[k], 2));
                            let cost = hpwl
                                + (x_exp as i64) * 800
                                + (z_exp as i64) * 400
                                + if aabb_ov { 50_000 } else { 0 };
                            let side = if go_south {
                                ChannelSide::South
                            } else {
                                ChannelSide::North
                            };
                            if best.is_none_or(|(bc, _, _)| cost < bc) {
                                best = Some((cost, (ox, oy, oz), side));
                            }
                        }
                    }
                    min_z += step;
                }
            }
            min_x += step;
        }
    }

    if let Some((_, orig, side)) = best {
        (orig, side)
    } else {
        // Guaranteed fallback: place strictly South of board near `tgt_x_lo`.
        let ox = tgt_x_lo - m.local_min.0;
        let oz = board_max_z + 12 - m.local_min.2;
        ((ox, oy, oz), ChannelSide::South)
    }
}

/// General short-consumer slide-back & downstream column pull-West:
/// For each column `c >= 1`, if a macro `m` receives all its multi-bit channel inputs from column
/// `c - 1` and its widest producer `src` ends strictly West of `col_max_x[c - 1]`, slide `m` West
/// into the open East pocket behind `src` whenever zero AABB/pin/collector conflicts arise.
/// Whenever column `c`'s rightmost X shrinks (or tucks completely inside column `c - 1`), pull
/// columns `c + 1..` West while preserving required inter-column corridor clearances.
#[allow(clippy::too_many_arguments)]
fn slide_back_short_consumers(
    prepared: &[PreparedMacro],
    buses: &[BusNetSpec],
    name_map: &BTreeMap<&str, usize>,
    columns: &[Vec<usize>],
    directed: &DirectedNetAnalysis,
    col_west_pads: &[i32],
    col_east_pads: &[i32],
    origins: &mut [Point],
    aabbs: &mut [(Point, Point)],
    cols: &[usize],
) {
    let n = prepared.len();
    let mut fan_dst_macros: BTreeSet<usize> = BTreeSet::new();
    for f in &directed.fanouts {
        for &bi in &f.bus_idxs {
            if let Some(&ti) = name_map.get(buses[bi].to_inst.as_str()) {
                fan_dst_macros.insert(ti);
            }
        }
    }
    let local_dir_set: BTreeSet<usize> = directed.local_direct.iter().copied().collect();

    for c_idx in 1..columns.len() {
        let prev_col = c_idx - 1;
        let prev_col_max_x = columns[prev_col]
            .iter()
            .map(|&k| aabbs[k].1 .0)
            .max()
            .unwrap_or(i32::MIN);
        if prev_col_max_x == i32::MIN {
            continue;
        }
        let old_col_max_x = columns[c_idx]
            .iter()
            .map(|&k| aabbs[k].1 .0)
            .max()
            .unwrap_or(i32::MIN);

        // Precompute Z intervals of any East collectors on `prev_col`.
        let mut prev_coll_z_spans: Vec<(i32, i32)> = Vec::new();
        for coll in &directed.collectors {
            if coll.c_src != prev_col {
                continue;
            }
            let mut zlo = i32::MAX;
            let mut zhi = i32::MIN;
            for &bi in &coll.bus_idxs {
                let fi = name_map[buses[bi].from_inst.as_str()];
                let z = origins[fi].2 + prepared[fi].tile.outputs[&buses[bi].from_port][0].2;
                zlo = zlo.min(z);
                zhi = zhi.max(z);
            }
            if zlo <= zhi {
                prev_coll_z_spans.push((zlo, zhi));
            }
        }

        let mut any_slid = false;
        let mut slid_has_local_east = false;

        for &m in &columns[c_idx] {
            if prepared[m].spec.fixed_origin.is_some() || fan_dst_macros.contains(&m) {
                continue;
            }
            // Inspect all multi-bit channel inputs to `m`.
            let mut best_src: Option<(usize, usize, usize)> = None; // (width, bus_idx, fi)
            let mut all_from_prev = true;
            for (bi, bus) in buses.iter().enumerate() {
                if bus.mode == BusRouteMode::VerticalControl {
                    continue;
                }
                if name_map.get(bus.to_inst.as_str()) != Some(&m) {
                    continue;
                }
                let fi = name_map[bus.from_inst.as_str()];
                if cols[fi] != prev_col {
                    all_from_prev = false;
                    break;
                }
                let spts = &prepared[fi].tile.outputs[&bus.from_port];
                let dpts = &prepared[m].tile.inputs[&bus.to_port];
                let w = bus
                    .resolve_ranges(spts.len(), dpts.len())
                    .map(|(sw, dw)| sw.max(dw))
                    .unwrap_or(1);
                if best_src.is_none_or(|(bw, _, _)| w > bw) {
                    best_src = Some((w, bi, fi));
                }
            }
            let Some((_, primary_bi, src)) = best_src else {
                continue;
            };
            if !all_from_prev {
                continue;
            }
            let src_max_x = aabbs[src].1 .0;
            if src_max_x + 24 >= prev_col_max_x {
                continue;
            }
            // Count West-facing `y >= 0` VerticalControl inputs on `m` to size clear X corridor.
            let mut m_west_y0_vctl = 0i32;
            for bus in buses {
                if bus.mode != BusRouteMode::VerticalControl {
                    continue;
                }
                if name_map.get(bus.to_inst.as_str()) == Some(&m) {
                    if let Some(pts) = prepared[m].tile.inputs.get(&bus.to_port) {
                        if !pts.is_empty()
                            && pts[0].1 + prepared[m].spec.y_offset >= 0
                            && infer_input_info(&prepared[m].tile, pts).entry_dir == Dir::East
                        {
                            m_west_y0_vctl += 1;
                        }
                    }
                }
            }
            let pbus = &buses[primary_bi];
            let src_z = origins[src].2 + prepared[src].tile.outputs[&pbus.from_port][0].2;
            let dst_z = origins[m].2 + prepared[m].tile.inputs[&pbus.to_port][0].2;
            let needed_gap = if src_z == dst_z {
                (14 + 2 * m_west_y0_vctl).max(15)
            } else {
                (16 + 2 * m_west_y0_vctl).max(18)
            };
            let new_min_x = src_max_x + 1 + needed_gap;
            if new_min_x + 8 >= aabbs[m].0 .0 {
                continue;
            }
            let new_orig = (new_min_x - prepared[m].local_min.0, origins[m].1, origins[m].2);
            let new_aabb = world_aabb(&prepared[m], new_orig);

            // 1. Check padded AABB clearance against all other macros.
            let hits_other = (0..n).any(|k| k != m && boxes_overlap_padded(new_aabb, aabbs[k], 4));
            if hits_other {
                continue;
            }
            // 2. Ensure `new_aabb` does not block any unrelated East output from `prev_col`.
            let blocks_prev_east = buses.iter().any(|ob| {
                if ob.mode == BusRouteMode::VerticalControl {
                    return false;
                }
                let ofi = name_map[ob.from_inst.as_str()];
                let oti = name_map[ob.to_inst.as_str()];
                if cols[ofi] != prev_col || oti == m {
                    return false;
                }
                let oz = origins[ofi].2 + prepared[ofi].tile.outputs[&ob.from_port][0].2;
                oz >= new_aabb.0 .2 - 3 && oz <= new_aabb.1 .2 + 3
            });
            if blocks_prev_east {
                continue;
            }
            // 3. Ensure `new_aabb` stays clear of `prev_col`'s East collector spine(s).
            let hits_prev_coll = prev_coll_z_spans.iter().any(|&(cz0, cz1)| {
                new_aabb.1 .0 >= prev_col_max_x - 3
                    && new_aabb.1 .2 >= cz0 - 4
                    && new_aabb.0 .2 <= cz1 + 4
            });
            if hits_prev_coll {
                continue;
            }
            // 4. Ensure any `local_direct` East output from `m` isn't blocked by a wider `prev_col` macro.
            let mut has_local_out = false;
            let mut local_out_blocked = false;
            for (bi, ob) in buses.iter().enumerate() {
                if !local_dir_set.contains(&bi) || name_map[ob.from_inst.as_str()] != m {
                    continue;
                }
                has_local_out = true;
                let oz = new_orig.2 + prepared[m].tile.outputs[&ob.from_port][0].2;
                if columns[prev_col].iter().any(|&k| {
                    aabbs[k].1 .0 > new_aabb.1 .0 - 2
                        && oz >= aabbs[k].0 .2 - 3
                        && oz <= aabbs[k].1 .2 + 3
                }) {
                    local_out_blocked = true;
                    break;
                }
            }
            if local_out_blocked {
                continue;
            }

            origins[m] = new_orig;
            aabbs[m] = new_aabb;
            any_slid = true;
            slid_has_local_east |= has_local_out;
        }

        if !any_slid || c_idx + 1 >= columns.len() {
            continue;
        }

        // Compute new rightmost X of column `c_idx` and pull columns `c_idx + 1..` West if clear!
        let new_col_max_x = columns[c_idx]
            .iter()
            .map(|&k| aabbs[k].1 .0)
            .max()
            .unwrap_or(prev_col_max_x);
        if new_col_max_x >= old_col_max_x {
            continue;
        }

        let next_col = c_idx + 1;
        let next_set: BTreeSet<usize> = columns[next_col].iter().copied().collect();
        // Count distinct West-entering channel feeds on `next_col` (fanout trunks + non-fanout West buses)
        // so we preserve enough X space for `even_odd_bus_cross` stepping if `next_col` has >= 2 feeds.
        let mut next_west_feeds = 0i32;
        let mut next_fan_buses: BTreeSet<usize> = BTreeSet::new();
        for f in &directed.fanouts {
            if f.c_dst == next_col {
                next_west_feeds += 1;
                next_fan_buses.extend(f.bus_idxs.iter().copied());
            }
        }
        let mut next_west_ports: BTreeSet<(usize, String)> = BTreeSet::new();
        for (bi, bus) in buses.iter().enumerate() {
            if bus.mode == BusRouteMode::VerticalControl
                || next_fan_buses.contains(&bi)
                || local_dir_set.contains(&bi)
            {
                continue;
            }
            let ti = name_map[bus.to_inst.as_str()];
            if next_set.contains(&ti) {
                let pts = &prepared[ti].tile.inputs[&bus.to_port];
                if infer_input_info(&prepared[ti].tile, pts).entry_dir == Dir::East {
                    next_west_ports.insert((ti, bus.to_port.clone()));
                }
            }
        }
        next_west_feeds += next_west_ports.len() as i32;
        let tall_crossing_pad = if next_west_feeds >= 3 {
            48
        } else if next_west_feeds == 2 {
            20
        } else {
            0
        };

        let effective_right = new_col_max_x.max(prev_col_max_x);
        let right_pad = if new_col_max_x <= prev_col_max_x {
            col_east_pads[prev_col] + if slid_has_local_east { 4 } else { 0 }
        } else {
            col_east_pads[c_idx]
        };
        let target_next_min_x =
            effective_right + right_pad + col_west_pads[next_col].max(tall_crossing_pad);
        let cur_next_min_x = columns[next_col]
            .iter()
            .map(|&k| aabbs[k].0 .0)
            .min()
            .unwrap_or(target_next_min_x);
        let shift = cur_next_min_x - target_next_min_x;
        if shift <= 0 {
            continue;
        }
        // Verify shifting columns `next_col..` West by `shift` has zero AABB overlap with earlier/fixed macros.
        let downstream: Vec<usize> = columns[next_col..]
            .iter()
            .flatten()
            .copied()
            .filter(|&k| prepared[k].spec.fixed_origin.is_none())
            .collect();
        let downstream_set: BTreeSet<usize> = downstream.iter().copied().collect();
        let shift_ok = downstream.iter().all(|&k| {
            let cand_orig = (origins[k].0 - shift, origins[k].1, origins[k].2);
            let cand_aabb = world_aabb(&prepared[k], cand_orig);
            (0..n)
                .filter(|o| !downstream_set.contains(o))
                .all(|o| !boxes_overlap_padded(cand_aabb, aabbs[o], 4))
        });
        if shift_ok {
            for k in downstream {
                origins[k].0 -= shift;
                aabbs[k] = world_aabb(&prepared[k], origins[k]);
            }
        }
    }
}

/// Normalize logical channel buses into directed physical networks for a columnar placement:
/// 1. Multi-driver column Wire-OR Z-collectors (`>= 2` sources in column `c_src` -> `(ti, to_port)`).
/// 2. Multi-sink column fanout Z-trunks (`(fi, from_port)` -> `>= 2` sinks on West face of `c_dst`).
/// 3. Adjacent-column 1-to-1 local direct buses (`c_src + 1 == c_dst`, exiting East -> entering West).
fn analyze_directed_networks(
    prepared: &[PreparedMacro],
    name_map: &BTreeMap<&str, usize>,
    buses: &[BusNetSpec],
    cols: &[usize],
) -> DirectedNetAnalysis {
    let mut out = DirectedNetAnalysis::default();

    // Group channel buses by `(ti, to_port)` to detect multi-driver Wire-OR destinations.
    let mut by_dst: BTreeMap<(usize, String), Vec<usize>> = BTreeMap::new();
    let mut by_src: BTreeMap<(usize, String), Vec<usize>> = BTreeMap::new();
    for (bi, bus) in buses.iter().enumerate() {
        if bus.mode == BusRouteMode::VerticalControl {
            continue;
        }
        let fi = name_map[bus.from_inst.as_str()];
        let ti = name_map[bus.to_inst.as_str()];
        by_dst.entry((ti, bus.to_port.clone())).or_default().push(bi);
        by_src.entry((fi, bus.from_port.clone())).or_default().push(bi);
    }

    let mut claimed: BTreeSet<usize> = BTreeSet::new();

    // 1. Column Wire-OR Z-collectors: destination `(ti, to_port)` has `>= 2` drivers (with at least
    //    one `WireOr`) where `>= 2` drivers come from distinct macros in the SAME column `c_src`!
    for ((ti, to_port), dst_buses) in &by_dst {
        let is_wor_dst = dst_buses.len() >= 2
            && dst_buses
                .iter()
                .any(|&bi| buses[bi].mode == BusRouteMode::WireOr);
        if !is_wor_dst {
            continue;
        }
        let dst_pts = &prepared[*ti].tile.inputs[to_port];
        let dst_y0 = dst_pts[0].1 + prepared[*ti].spec.y_offset;
        let mut by_src_col: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for &bi in dst_buses {
            let fi = name_map[buses[bi].from_inst.as_str()];
            if cols[fi] == usize::MAX || cols[fi] == cols[*ti] {
                continue;
            }
            let src_pts = &prepared[fi].tile.outputs[&buses[bi].from_port];
            let src_y0 = src_pts[buses[bi].src_offset].1 + prepared[fi].spec.y_offset;
            let src_aabb = (prepared[fi].local_min, prepared[fi].local_max);
            let out_dir = infer_output_dir(&prepared[fi].tile, src_pts, src_aabb);
            if src_y0 == dst_y0 + 2 * (buses[bi].dst_offset as i32) && out_dir == Dir::East {
                by_src_col.entry(cols[fi]).or_default().push(bi);
            }
        }
        for (c_src, group) in by_src_col {
            // Require `>= 2` distinct source macros in column `c_src`.
            let distinct_srcs: BTreeSet<usize> = group
                .iter()
                .map(|&bi| name_map[buses[bi].from_inst.as_str()])
                .collect();
            if distinct_srcs.len() < 2 {
                continue;
            }
            let dst_info = infer_input_info(&prepared[*ti].tile, dst_pts);
            let direct_to_dst = cols[*ti] == c_src + 1
                && group.len() == dst_buses.len()
                && dst_info.entry_dir == Dir::East
                && !dst_info.multi_reader_floor;
            for &bi in &group {
                claimed.insert(bi);
            }
            out.collectors.push(ColCollectorSpec {
                c_src,
                ti: *ti,
                to_port: to_port.clone(),
                bus_idxs: group,
                direct_to_dst,
            });
        }
    }

    // 2. Column Multi-Sink Fanout Z-trunks: producer `(fi, from_port)` drives `>= 2` distinct
    //    sinks on the West face (`Dir::East`) of the SAME column `c_dst` (`cols[fi] < c_dst`).
    for ((fi, from_port), src_buses) in &by_src {
        if src_buses.len() < 2 || cols[*fi] == usize::MAX {
            continue;
        }
        let src_pts = &prepared[*fi].tile.outputs[from_port];
        let src_aabb = (prepared[*fi].local_min, prepared[*fi].local_max);
        let out_dir = infer_output_dir(&prepared[*fi].tile, src_pts, src_aabb);
        if out_dir != Dir::East {
            continue;
        }
        let src_y0 = src_pts[0].1 + prepared[*fi].spec.y_offset;
        let mut by_dst_col: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for &bi in src_buses {
            if claimed.contains(&bi) || buses[bi].mode == BusRouteMode::WireOr {
                continue;
            }
            let ti = name_map[buses[bi].to_inst.as_str()];
            if cols[ti] == usize::MAX || cols[ti] <= cols[*fi] {
                continue;
            }
            // Only pure single-driver destination ports enter a fanout Z-trunk cleanly.
            if by_dst[&(ti, buses[bi].to_port.clone())].len() > 1 {
                continue;
            }
            let dst_pts = &prepared[ti].tile.inputs[&buses[bi].to_port];
            let dinfo = infer_input_info(&prepared[ti].tile, dst_pts);
            let dst_y0 = dst_pts[0].1 + prepared[ti].spec.y_offset;
            if buses[bi].src_offset == 0
                && buses[bi].dst_offset == 0
                && src_y0 == dst_y0
                && dinfo.entry_dir == Dir::East
                && !dinfo.multi_reader_floor
            {
                by_dst_col.entry(cols[ti]).or_default().push(bi);
            }
        }
        for (c_dst, group) in by_dst_col {
            let distinct_dsts: BTreeSet<usize> = group
                .iter()
                .map(|&bi| name_map[buses[bi].to_inst.as_str()])
                .collect();
            if distinct_dsts.len() < 2 {
                continue;
            }
            for &bi in &group {
                claimed.insert(bi);
            }
            out.fanouts.push(ColFanoutSpec {
                fi: *fi,
                from_port: from_port.clone(),
                c_dst,
                bus_idxs: group,
                adjacent_src: cols[*fi] + 1 == c_dst,
            });
        }
    }

    // 3. Adjacent-column 1-to-1 local direct buses (`c_src + 1 == c_dst`, exiting East -> entering West).
    for (bi, bus) in buses.iter().enumerate() {
        if bus.mode != BusRouteMode::DirectChannel || claimed.contains(&bi) {
            continue;
        }
        let fi = name_map[bus.from_inst.as_str()];
        let ti = name_map[bus.to_inst.as_str()];
        if cols[fi] == usize::MAX || cols[ti] != cols[fi] + 1 {
            continue;
        }
        if by_src[&(fi, bus.from_port.clone())].len() != 1
            || by_dst[&(ti, bus.to_port.clone())].len() != 1
        {
            continue;
        }
        // Also ensure no VerticalControl shares this source port.
        let vctl_shares_src = buses.iter().any(|ob| {
            ob.mode == BusRouteMode::VerticalControl
                && ob.from_inst == bus.from_inst
                && ob.from_port == bus.from_port
        });
        if vctl_shares_src {
            continue;
        }
        let src_pts = &prepared[fi].tile.outputs[&bus.from_port];
        let dst_pts = &prepared[ti].tile.inputs[&bus.to_port];
        let src_aabb = (prepared[fi].local_min, prepared[fi].local_max);
        let out_dir = infer_output_dir(&prepared[fi].tile, src_pts, src_aabb);
        let dinfo = infer_input_info(&prepared[ti].tile, dst_pts);
        let src_y0 = src_pts[bus.src_offset].1 + prepared[fi].spec.y_offset;
        let dst_y0 = dst_pts[bus.dst_offset].1 + prepared[ti].spec.y_offset;
        if out_dir == Dir::East
            && dinfo.entry_dir == Dir::East
            && !dinfo.multi_reader_floor
            && src_y0 == dst_y0
        {
            out.local_direct.push(bi);
        }
    }

    out
}

fn directional_face_bound(
    plan: &CandidatePlacement,
    m_idx: usize,
    x_pin: i32,
    z_pin: i32,
    dir_key: i32,
    goes_south: bool,
) -> i32 {
    let mut bound = if dir_key > 0 {
        plan.aabbs[m_idx].1 .0.max(x_pin)
    } else {
        plan.aabbs[m_idx].0 .0.min(x_pin)
    };
    let my_col = plan.cols[m_idx];
    for _ in 0..plan.aabbs.len().max(1) {
        let prev = bound;
        for (k, &(mn, mx)) in plan.aabbs.iter().enumerate() {
            if k == m_idx {
                continue;
            }
            let z_hits = if goes_south {
                mx.2 >= z_pin - 2
            } else {
                mn.2 <= z_pin + 2
            };
            if !z_hits {
                continue;
            }
            let same_col = my_col != usize::MAX && plan.cols[k] == my_col;
            if dir_key > 0 {
                if same_col || (mn.0 <= bound + 3 && mx.0 >= x_pin - 2) {
                    bound = bound.max(mx.0);
                }
            } else if same_col || (mx.0 >= bound - 3 && mn.0 <= x_pin + 2) {
                bound = bound.min(mn.0);
            }
        }
        if bound == prev {
            break;
        }
    }
    bound
}

/// Check that a vertical stub at `x_stub` heading South (`goes_south`) or North from `(x_pin, z_pin)`
/// plus its horizontal lead outside macro `m_idx` clears all other macro AABBs and pre-routed cells.
#[allow(clippy::too_many_arguments)]
fn directional_stub_clear(
    plan: &CandidatePlacement,
    tile: &Tile,
    m_idx: usize,
    x_stub: i32,
    x_pin: i32,
    z_pin: i32,
    y_lo: i32,
    y_hi: i32,
    goes_south: bool,
    board_min_z: i32,
    board_max_z: i32,
) -> bool {
    let (z_ray_lo, z_ray_hi) = if goes_south {
        (z_pin, board_max_z.max(z_pin))
    } else {
        (board_min_z.min(z_pin), z_pin)
    };
    let my_aabb = plan.aabbs[m_idx];
    // 1. Check against all other macro AABBs (with 2-block electrical halo).
    let (hx_lo, hx_hi) = (x_pin.min(x_stub), x_pin.max(x_stub));
    for (k, &(mn, mx)) in plan.aabbs.iter().enumerate() {
        if k == m_idx {
            continue;
        }
        if mx.1 < y_lo - 2 || mn.1 > y_hi + 2 {
            continue;
        }
        // Vertical stub ray at `x_stub`:
        if x_stub >= mn.0 - 2 && x_stub <= mx.0 + 2 && mx.2 >= z_ray_lo - 2 && mn.2 <= z_ray_hi + 2
        {
            return false;
        }
        // Horizontal lead outside `m_idx` at `z_pin`:
        if z_pin >= mn.2 - 2 && z_pin <= mx.2 + 2 && hx_hi >= mn.0 - 1 && hx_lo <= mx.0 + 1 {
            return false;
        }
    }
    // 2. Check against already-placed cells in `tile.build.cells` along `x_stub ± 1`
    //    (skipping cells belonging to `m_idx` near `z_pin`).
    for (&(cx, cy, cz), _) in tile
        .build
        .cells
        .range((x_stub - 1, i32::MIN, i32::MIN)..=(x_stub + 1, i32::MAX, i32::MAX))
    {
        if cy < y_lo - 1 || cy > y_hi + 1 {
            continue;
        }
        if cz < z_ray_lo - 1 || cz > z_ray_hi + 1 {
            continue;
        }
        let in_self = cx >= my_aabb.0 .0 - 1
            && cx <= my_aabb.1 .0 + 1
            && cz >= z_pin - 1
            && cz <= z_pin + 1;
        if !in_self {
            return false;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn alloc_x_directional(
    base_x: i32,
    dir_key: i32,
    min_gap: i32,
    plan: &CandidatePlacement,
    tile: &Tile,
    m_idx: usize,
    x_pin: i32,
    z_pin: i32,
    y_lo: i32,
    y_hi: i32,
    goes_south: bool,
    board_min_z: i32,
    board_max_z: i32,
    used: &mut Vec<i32>,
) -> i32 {
    let step = if dir_key < 0 { -1 } else { 1 };
    let mut x = base_x;
    for _ in 0..600 {
        let gap_ok = used.iter().all(|&u| (u - x).abs() >= min_gap);
        if gap_ok
            && directional_stub_clear(
                plan,
                tile,
                m_idx,
                x,
                x_pin,
                z_pin,
                y_lo,
                y_hi,
                goes_south,
                board_min_z,
                board_max_z,
            )
        {
            used.push(x);
            return x;
        }
        x += step;
    }
    // Fallback: gap-only allocation if 600-step scan saturated.
    x = base_x;
    while used.iter().any(|&u| (u - x).abs() < min_gap) {
        x += step;
    }
    used.push(x);
    x
}

fn world_aabb(m: &PreparedMacro, origin: Point) -> (Point, Point) {
    (
        (
            m.local_min.0 + origin.0,
            m.local_min.1 + origin.1,
            m.local_min.2 + origin.2,
        ),
        (
            m.local_max.0 + origin.0,
            m.local_max.1 + origin.1,
            m.local_max.2 + origin.2,
        ),
    )
}

fn boxes_overlap_padded(a: (Point, Point), b: (Point, Point), pad: i32) -> bool {
    a.0 .0 - pad <= b.1 .0
        && a.1 .0 + pad >= b.0 .0
        && a.0 .1 <= b.1 .1
        && a.1 .1 >= b.0 .1
        && a.0 .2 - pad <= b.1 .2
        && a.1 .2 + pad >= b.0 .2
}

fn shift_clear_of_boxes(
    m: &PreparedMacro,
    mut orig: Point,
    boxes: &[(Point, Point)],
    pad: i32,
) -> Point {
    loop {
        let cur = world_aabb(m, orig);
        if let Some(hit) = boxes.iter().find(|&&b| boxes_overlap_padded(cur, b, pad)) {
            orig.0 = hit.1 .0 + pad + 1 - m.local_min.0;
        } else {
            return orig;
        }
    }
}

// ============================================================================
// 3. Port Direction & Lever Style Analysis
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct InputPortInfo {
    /// Direction signal travels when entering the macro (`Dir::East` for west-facing lever).
    entry_dir: Dir,
    /// If true, this is a floor lever with >= 2 readers (e.g. `PipelineReg::clk`) that must be
    /// replaced with DUST driven by an adjacent repeater rather than replaced directly by a repeater.
    multi_reader_floor: bool,
}

fn infer_output_dir(tile: &Tile, pts: &[Point], aabb: (Point, Point)) -> Dir {
    let p = pts[0];
    // Prefer direction opposite to a feeding repeater/comparator behind `p`.
    for dir in [Dir::East, Dir::West, Dir::South, Dir::North] {
        let (dx, dz) = dir.delta();
        let behind = (p.0 - dx, p.1, p.2 - dz);
        let ahead = (p.0 + dx, p.1, p.2 + dz);
        if tile.build.cells.contains_key(&ahead) {
            continue;
        }
        if let Some(st) = tile.build.cells.get(&behind) {
            let want = format!("facing={}", dir.repeater_toward());
            if (st.starts_with("minecraft:repeater[") || st.starts_with("minecraft:comparator["))
                && st.contains(&want)
            {
                return dir;
            }
        }
    }
    // Fallback: cardinal direction closest to an AABB face with empty cell ahead.
    let mut best = Dir::East;
    let mut best_dist = i32::MAX;
    for (dir, dist) in [
        (Dir::East, (aabb.1 .0 - p.0).abs()),
        (Dir::West, (p.0 - aabb.0 .0).abs()),
        (Dir::South, (aabb.1 .2 - p.2).abs()),
        (Dir::North, (p.2 - aabb.0 .2).abs()),
    ] {
        let (dx, dz) = dir.delta();
        if !tile.build.cells.contains_key(&(p.0 + dx, p.1, p.2 + dz)) && dist < best_dist {
            best = dir;
            best_dist = dist;
        }
    }
    best
}

fn infer_input_info(tile: &Tile, pts: &[Point]) -> InputPortInfo {
    let p = pts[0];
    if let Some(st) = tile.build.cells.get(&p) {
        if st.contains("face=wall") {
            let entry_dir = if st.contains("facing=west") {
                Dir::East
            } else if st.contains("facing=east") {
                Dir::West
            } else if st.contains("facing=north") {
                Dir::South
            } else {
                Dir::North
            };
            return InputPortInfo {
                entry_dir,
                multi_reader_floor: false,
            };
        }
    }
    // Floor lever: count cardinal redstone neighbors reading from `p`.
    let mut readers = Vec::new();
    for dir in [Dir::East, Dir::West, Dir::South, Dir::North] {
        let (dx, dz) = dir.delta();
        let nb = (p.0 + dx, p.1, p.2 + dz);
        if let Some(st) = tile.build.cells.get(&nb) {
            if st.starts_with("minecraft:redstone_wire")
                || st.starts_with("minecraft:repeater")
                || st.starts_with("minecraft:comparator")
                || is_solid_opaque(st)
            {
                readers.push(dir);
            }
        }
    }
    if readers.len() == 1 {
        InputPortInfo {
            entry_dir: readers[0],
            multi_reader_floor: false,
        }
    } else {
        // Multi-reader floor lever (e.g. `PipelineReg.clk`, `Memory::register_file().clk`):
        // find an open side whose 3-block approach corridor (`1..=3` blocks out) is voxel-clear
        // (`vctl_cell_clear`), so we never collide with a neighboring control rail (e.g. `rf.enable`)!
        let dirs = [Dir::West, Dir::South, Dir::North, Dir::East];
        let approach = dirs
            .into_iter()
            .find(|&d| {
                let (dx, dz) = d.delta();
                (1..=3).all(|k| vctl_cell_clear(tile, (p.0 + k * dx, p.1, p.2 + k * dz), p, p, p))
            })
            .or_else(|| {
                dirs.into_iter().find(|&d| {
                    let (dx, dz) = d.delta();
                    (1..=2)
                        .all(|k| vctl_cell_clear(tile, (p.0 + k * dx, p.1, p.2 + k * dz), p, p, p))
                })
            })
            .or_else(|| {
                dirs.into_iter().find(|&d| {
                    let (dx, dz) = d.delta();
                    !tile.build.cells.contains_key(&(p.0 + dx, p.1, p.2 + dz))
                })
            })
            .unwrap_or(Dir::South);
        InputPortInfo {
            entry_dir: approach.opposite(),
            multi_reader_floor: true,
        }
    }
}

// ============================================================================
// 4. Candidate Physical Synthesis: Left-Edge Channel Router + AutoCross + WireOr + VerticalControl
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum ChannelSide {
    North,
    Mid,
    South,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HubApproach {
    Direct,
    HubStraight,
    HubSouth,
    HubNorth,
}

struct BusPlan {
    bus_idx: usize,
    from_idx: usize,
    to_idx: usize,
    width: usize,
    y_base: i32,
    dy: i32,
    /// Starting tap coordinates for each bit (after shared fanout trunk if any).
    start_pts: Vec<Point>,
    /// Final destination coordinates (either macro lever or wire-OR hub).
    dst_pts: Vec<Point>,
    /// Approach style into destination.
    approach: HubApproach,
    /// Target wire-OR hub points (when `approach != HubApproach::Direct`).
    hub_pts: Vec<Point>,
    /// Allocated exit vertical-stub X coordinate.
    x_out: i32,
    /// Allocated entry vertical-stub X coordinate.
    x_in: i32,
    /// Source tap Z.
    z_out: i32,
    /// Destination hub/pin Z.
    z_in: i32,
    /// Assigned channel side (`North`, `Mid`, `South`).
    channel: ChannelSide,
    /// Assigned track index within `channel`.
    track: usize,
    /// Final physical Z coordinate of the horizontal X-trunk.
    z_lane: i32,
    /// Whether this bus starts from a fanout trunk (already dust -> must step N/S with `first = true`).
    from_fanout_trunk: bool,
    /// Whether destination lever is a multi-reader floor lever.
    multi_reader_floor: bool,
    /// Destination entry direction.
    dst_entry_dir: Dir,
    /// Optional west perimeter bypass `(x_bypass, z_from_chan, z_to_chan)` when `TwoRowUFold`
    /// `Mid` channel encounters an unresolvable 2-cycle crossing.
    bypass_x: Option<(i32, i32, i32)>,
    /// Metal layer tier (`0` = M1 base plane `y = y_base`, `>= 1` = elevated M2+ overpass).
    metal_tier: usize,
    /// Exact elevated Y base coordinate when `metal_tier >= 1`.
    m2_y_elev: i32,
    /// When `metal_tier >= 1`: `(z_via_start, x_out_odd, x_in_odd)` for the 3D M1↔M2 even/odd diagonal via ramps.
    m2_via: Option<(i32, i32, i32)>,
    /// Optional index in `bus_plans` of a same-channel, same-destination `WireOr` host bus whose
    /// horizontal X-trunk this bus merges into directly via `BoardRouter::or_into`!
    or_trunk_tap: Option<usize>,
}

#[derive(Debug, Clone)]
struct PlannedCrossing {
    /// Index in `bus_plans` of the X-running bus (along `z = cz`).
    x_bus: usize,
    /// Index in `bus_plans` of the Z-running bus (stub at `x = cx`).
    z_bus: usize,
    /// True if it's `z_bus`'s exit stub (`x_out`), false if entry stub (`x_in`).
    z_is_out_stub: bool,
    cx: i32,
    cz: i32,
    y_base: i32,
    /// Bit width of the X-running bus.
    x_width: usize,
    /// Bit width of the Z-running bus.
    z_width: usize,
    /// `+1` if `x_bus` runs East (`+X`), `-1` if West (`-X`).
    x_dir: i32,
    /// `+1` if `z_bus` stub runs South (`+Z`), `-1` if North (`-Z`).
    z_dir: i32,
}

/// Emit a flat 1-bit Z-running dust+repeater ray along fixed `(x, y)` from `z_start`
/// (already placed DUST!) to `z_end` (inclusive), stepping by `z_step ∈ {+1, -1}`:
/// - `reserved_dust`: Z coordinates that MUST remain DUST (tap stations / contributor hubs).
/// - `force_end_rep`: when true, places a repeater facing `z_step` at `z_end`.
/// - Maintains `age <= 14` (`ss >= 2`) across every dust cell via exact lookahead!
#[allow(clippy::too_many_arguments)]
fn emit_z_ray(
    router: &mut BoardRouter,
    x: i32,
    y: i32,
    z_start: i32,
    z_end: i32,
    z_step: i32,
    reserved_dust: &BTreeSet<i32>,
    force_end_rep: bool,
    init_age: usize,
    label: &str,
) -> Result<(usize, usize), HdlError> {
    if z_start == z_end {
        return Ok((0, 0));
    }
    debug_assert_eq!((z_end - z_start).signum(), z_step);
    let dir = if z_step > 0 { Dir::South } else { Dir::North };
    let mut zs = Vec::new();
    let mut z = z_start + z_step;
    loop {
        zs.push(z);
        if z == z_end {
            break;
        }
        z += z_step;
    }
    let len = zs.len();
    let mut can_rep = vec![false; len];
    for (k, &zk) in zs.iter().enumerate() {
        if k + 1 == len {
            can_rep[k] = force_end_rep;
        } else {
            can_rep[k] = !reserved_dust.contains(&zk);
        }
    }

    let mut age = init_age;
    let mut reps = 0usize;
    for (k, &zk) in zs.iter().enumerate() {
        let force_here = k + 1 == len && force_end_rep;
        let must_refresh = if !force_here && can_rep[k] {
            if let Some(ns) = ((k + 1)..len).find(|&j| can_rep[j]) {
                age + (ns - k) > 14
            } else {
                age + (len - k) > 14
            }
        } else {
            false
        };
        let place_rep = force_here || (can_rep[k] && (age >= 13 || must_refresh));
        if place_rep {
            router.rep((x, y, zk), dir.repeater_toward())?;
            age = 0;
            reps += 1;
        } else {
            age += 1;
            if age > 15 {
                return Err(err(format!(
                    "emit_z_ray {label}: signal strength exhausted at ({x},{y},{zk})"
                )));
            }
            router.on_auto((x, y, zk), DUST)?;
            router.tile.build.labels.insert((x, y, zk), label.to_owned());
        }
    }
    Ok((reps, len))
}

/// Emit a 1-bit tapped Z-trunk ray from `z_start` to `z_end` along `z_step ∈ {+1, -1}`,
/// automatically stitching through any pre-placed `even_odd_bus_cross` bridges along the ray!
#[allow(clippy::too_many_arguments)]
fn emit_z_ray_with_crossings(
    router: &mut BoardRouter,
    x: i32,
    y: i32,
    z_start: i32,
    z_end: i32,
    z_step: i32,
    reserved_dust: &BTreeSet<i32>,
    ray_crossings: &[(i32, Point, Point)], // sorted along `z_step`: (cz, ortho_in, ortho_out)
    label: &str,
) -> Result<(usize, usize), HdlError> {
    if z_start == z_end {
        return Ok((0, 0));
    }
    let mut cur_z = z_start;
    let mut cur_age = 1usize;
    let mut total_reps = 0usize;
    let mut total_len = 0usize;
    let mut seg = 0usize;
    for &(cz, o_in, o_out) in ray_crossings {
        let in_range = if z_step > 0 {
            cz > cur_z && cz < z_end
        } else {
            cz < cur_z && cz > z_end
        };
        if !in_range {
            continue;
        }
        let stop_z = o_in.2 - z_step;
        let seg_lbl = router
            .tile
            .build
            .labels
            .get(&(x, y, cur_z))
            .cloned()
            .unwrap_or_else(|| format!("{label}_s{seg}"));
        let (r, l) = emit_z_ray(
            router,
            x,
            y,
            cur_z,
            stop_z,
            z_step,
            reserved_dust,
            true,
            cur_age,
            &seg_lbl,
        )?;
        total_reps += r + 2;
        total_len += l + (o_out.2 - o_in.2).unsigned_abs() as usize + 1;
        cur_z = o_out.2;
        // `even_odd_bus_cross` `ortho_out` exits 5 dust blocks after its output repeater (ss = 10 -> age = 6).
        cur_age = 6;
        seg += 1;
    }
    if cur_z != z_end {
        let seg_lbl = router
            .tile
            .build
            .labels
            .get(&(x, y, cur_z))
            .cloned()
            .unwrap_or_else(|| format!("{label}_s{seg}"));
        let (r, l) = emit_z_ray(
            router,
            x,
            y,
            cur_z,
            z_end,
            z_step,
            reserved_dust,
            false,
            cur_age,
            &seg_lbl,
        )?;
        total_reps += r;
        total_len += l;
    }
    Ok((total_reps, total_len))
}

/// Check that a candidate multi-bit local inter-column bus path has zero voxel collisions
/// and zero horizontal dust crosstalk against all existing blocks in `tile`.
fn local_bus_path_clear(tile: &Tile, bit_paths: &[Vec<Point>]) -> bool {
    let cells = &tile.build.cells;
    for pts in bit_paths {
        let mut steps = vec![pts[0]];
        for pair in pts.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            if a.1 != b.1 || (a.0 != b.0 && a.2 != b.2) {
                return false;
            }
            let dx = (b.0 - a.0).signum();
            let dz = (b.2 - a.2).signum();
            let mut cur = a;
            while cur != b {
                cur = (cur.0 + dx, cur.1, cur.2 + dz);
                steps.push(cur);
            }
        }
        if steps.len() < 3 {
            return false;
        }
        let p_first = steps[0];
        let p_last = *steps.last().unwrap();
        for &p in &steps[1..steps.len() - 1] {
            if cells.contains_key(&p) || cells.contains_key(&(p.0, p.1 - 1, p.2)) {
                return false;
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = (p.0 + dx, p.1, p.2 + dz);
                if nb == p_first || nb == p_last {
                    continue;
                }
                if let Some(st) = cells.get(&nb) {
                    if st.starts_with("minecraft:redstone_wire")
                        || st.starts_with("minecraft:target")
                        || st.starts_with("minecraft:repeater")
                        || st.starts_with("minecraft:comparator")
                        || st.starts_with("minecraft:redstone_torch")
                        || st.starts_with("minecraft:redstone_wall_torch")
                    {
                        return false;
                    }
                }
            }
        }
    }
    true
}

/// Pre-route directed physical networks on `CompactMultiBankGrid` before global Left-Edge channel routing:
/// 1) Column Wire-OR Z-Collectors (`K` sources in one column -> 1 virtual bus or local direct!)
/// 2) Column Multi-Sink Fanout Z-Trunks (1 producer -> `K` sinks in one column, dual-trunk crossing-safe!)
/// 3) Adjacent-Column 1-to-1 Local Direct Buses (direct inter-column corridor jog, 0 perimeter tracks!)
#[allow(clippy::too_many_arguments)]
fn synthesize_directed_networks(
    router: &mut BoardRouter,
    plan: &CandidatePlacement,
    prepared: &[PreparedMacro],
    name_to_idx: &BTreeMap<String, usize>,
    raw_chan_indices: &[usize],
    vctl_indices: &[usize],
    work_buses: &mut Vec<BusNetSpec>,
    pre_src_overrides: &mut BTreeMap<usize, (Vec<Point>, Option<i32>, Dir, bool)>,
    pre_dst_overrides: &mut BTreeMap<
        usize,
        (Vec<Point>, Vec<Point>, HubApproach, Option<i32>, Dir, bool),
    >,
    shared_vctl_taps: &mut BTreeMap<usize, Vec<Point>>,
    used_stub_xs: &mut Vec<i32>,
    pre_routed_bits: &mut usize,
    pre_crossings_inserted: &mut usize,
    pre_crossing_blocks: &mut usize,
    local_west_wires: &mut Vec<((i32, i32), i32)>,
    local_east_wires: &mut Vec<((i32, i32), i32)>,
) -> Result<Vec<usize>, HdlError> {
    let mut consumed: BTreeSet<usize> = BTreeSet::new();
    let mut added_virtual: Vec<usize> = Vec::new();
    let debug = std::env::var_os("AUTOPLAN_DEBUG").is_some();

    // -------------------------------------------------------------------------
    // Pass 1: Column Wire-OR Z-Collectors
    // -------------------------------------------------------------------------
    for (ci, coll) in plan.directed.collectors.iter().enumerate() {
        let dst_q = format!("{}.{}", prepared[coll.ti].spec.name, coll.to_port);
        let full_dst_pts = router.tile.inputs[&dst_q].clone();
        let y_base = full_dst_pts[0].1;

        // Gather `(b_idx, fi, src_pts, dst_offset, width, z_src)` for every contributor.
        let mut contribs: Vec<(usize, usize, Vec<Point>, usize, usize, i32)> = Vec::new();
        let mut max_dst_w = 0usize;
        let mut widest_b_idx = coll.bus_idxs[0];
        let mut widest_w = 0usize;
        for &bi in &coll.bus_idxs {
            let bus = &work_buses[bi];
            let fi = name_to_idx[&bus.from_inst];
            let src_q = format!("{}.{}", prepared[fi].spec.name, bus.from_port);
            let raw_src = router.tile.outputs[&src_q].clone();
            let (sw, dw) = bus.resolve_ranges(raw_src.len(), full_dst_pts.len())?;
            let spts = raw_src[bus.src_offset..bus.src_offset + sw].to_vec();
            let zs = spts[0].2;
            max_dst_w = max_dst_w.max(bus.dst_offset + dw);
            if dw > widest_w {
                widest_w = dw;
                widest_b_idx = bi;
            }
            contribs.push((bi, fi, spts, bus.dst_offset, dw, zs));
        }

        let coll_z_min_pre = contribs.iter().map(|c| c.5).min().unwrap();
        let coll_z_max_pre = contribs.iter().map(|c| c.5).max().unwrap();
        let col_src_id = plan.cols[contribs[0].1];
        let mut col_src_max_x = contribs
            .iter()
            .map(|c| plan.aabbs[c.1].1 .0)
            .max()
            .unwrap_or(plan.col_x_span[contribs[0].1].1);
        for (k, aabb) in plan.aabbs.iter().enumerate() {
            if plan.cols[k] == col_src_id
                && aabb.1 .2 >= coll_z_min_pre - 2
                && aabb.0 .2 <= coll_z_max_pre + 2
            {
                col_src_max_x = col_src_max_x.max(aabb.1 .0);
            }
        }
        let mut x_coll = col_src_max_x + 4;
        while used_stub_xs.iter().any(|&u| (u - x_coll).abs() < 3) {
            x_coll += 1;
        }
        // Choose `z_exit`: for adjacent `direct_to_dst`, align directly to `full_dst_pts[0].2`;
        // otherwise pick the contributor Z closest to `full_dst_pts[0].2`.
        let mut z_exit = if coll.direct_to_dst {
            full_dst_pts[0].2
        } else {
            contribs
                .iter()
                .min_by_key(|c| (c.5 - full_dst_pts[0].2).abs())
                .unwrap()
                .5
        };
        let direct_ok = if coll.direct_to_dst {
            // Ensure no contributor sits at `z_exit ± 1` (which would collide with North/South hub repeater).
            !contribs.iter().any(|c| (c.5 - z_exit).abs() == 1)
                && full_dst_pts[0].0 >= x_coll + 3
        } else {
            false
        };
        if !direct_ok && contribs.iter().any(|c| (c.5 - z_exit).abs() == 1) {
            z_exit = contribs
                .iter()
                .min_by_key(|c| (c.5 - full_dst_pts[0].2).abs())
                .unwrap()
                .5;
        }

        // Verify that no non-collector macro in `c_src` has an East output inside `[z_min..z_max]`
        // that would have to cross `x_coll`! (Wait: even if one does, `direct_to_dst` only affects
        // this column's East corridor, so check any OTHER East output in `c_src`.)
        let coll_z_min = contribs.iter().map(|c| c.5).min().unwrap().min(z_exit);
        let coll_z_max = contribs.iter().map(|c| c.5).max().unwrap().max(z_exit);
        let blocks_other_east = raw_chan_indices.iter().any(|&obi| {
            if coll.bus_idxs.contains(&obi) {
                return false;
            }
            let ob = &work_buses[obi];
            let ofi = name_to_idx[&ob.from_inst];
            if plan.cols[ofi] != coll.c_src {
                return false;
            }
            let oq = format!("{}.{}", prepared[ofi].spec.name, ob.from_port);
            let opts = &router.tile.outputs[&oq];
            let od = infer_output_dir(&router.tile, opts, plan.aabbs[ofi]);
            let oz = opts[0].2;
            od == Dir::East && oz >= coll_z_min - 2 && oz <= coll_z_max + 2
        });
        if blocks_other_east {
            if debug {
                eprintln!(
                    "  [directed] skip collector #{ci} c_src={} -> {}.{} (blocks sibling East output)",
                    coll.c_src, prepared[coll.ti].spec.name, coll.to_port
                );
            }
            continue;
        }

        used_stub_xs.push(x_coll);
        let coll_prefix = format!("zcoll{ci}_{}_{}", prepared[coll.ti].spec.name, coll.to_port);
        let mut max_coll_gt = 0u32;
        let mut out_pts = Vec::with_capacity(max_dst_w);

        for bit in 0..max_dst_w {
            let y = y_base + 2 * bit as i32;
            let lbl = format!("{coll_prefix}_{bit}");
            let mut north_zs = BTreeSet::new();
            let mut south_zs = BTreeSet::new();
            let mut has_center = false;
            let mut bit_reps = 0usize;

            for &(bi, _, ref spts, dst_off, dw, zs) in &contribs {
                if bit < dst_off || bit >= dst_off + dw {
                    continue;
                }
                let sp = spts[bit - dst_off];
                let entry_rep_pt = (x_coll - 1, y, zs);
                let t = router.path(
                    &format!("{}_in{bi}_{bit}", coll_prefix),
                    &[sp, entry_rep_pt],
                    true,
                    true,
                )?;
                bit_reps = bit_reps.max(t.repeaters);
                if zs < z_exit {
                    north_zs.insert(zs);
                } else if zs > z_exit {
                    south_zs.insert(zs);
                } else {
                    has_center = true;
                }
            }
            if north_zs.is_empty() && south_zs.is_empty() && !has_center {
                continue;
            }

            // Hub cell at `(x_coll, y, z_exit)`.
            router.on_auto((x_coll, y, z_exit), DUST)?;
            router.tile.build.labels.insert((x_coll, y, z_exit), lbl.clone());

            let mut ray_reps = 0usize;
            if let Some(&zn_min) = north_zs.iter().next() {
                router.on_auto((x_coll, y, zn_min), DUST)?;
                router.tile.build.labels.insert((x_coll, y, zn_min), lbl.clone());
                let (r, _) = emit_z_ray(
                    router,
                    x_coll,
                    y,
                    zn_min,
                    z_exit - 1,
                    1,
                    &north_zs,
                    true,
                    1,
                    &lbl,
                )?;
                ray_reps = ray_reps.max(r);
            }
            if let Some(&zs_max) = south_zs.iter().next_back() {
                router.on_auto((x_coll, y, zs_max), DUST)?;
                router.tile.build.labels.insert((x_coll, y, zs_max), lbl.clone());
                let (r, _) = emit_z_ray(
                    router,
                    x_coll,
                    y,
                    zs_max,
                    z_exit + 1,
                    -1,
                    &south_zs,
                    true,
                    1,
                    &lbl,
                )?;
                ray_reps = ray_reps.max(r);
            }

            if direct_ok {
                let dp = full_dst_pts[bit];
                let t_out = router.path(
                    &format!("{coll_prefix}_out_{bit}"),
                    &[(x_coll, y, z_exit), dp],
                    true,
                    true,
                )?;
                let gt = ((bit_reps + ray_reps + t_out.repeaters) * 2) as u32;
                max_coll_gt = max_coll_gt.max(gt);
            } else {
                // Emit a clean 3-block East-isolated tap at `(x_coll + 3, y, z_exit)` for the channel router.
                let out_lbl = format!("{coll_prefix}_tap_{bit}");
                router.rep((x_coll + 1, y, z_exit), Dir::East.repeater_toward())?;
                router.on_auto((x_coll + 2, y, z_exit), DUST)?;
                router.tile.build.labels.insert((x_coll + 2, y, z_exit), out_lbl.clone());
                router.on_auto((x_coll + 3, y, z_exit), DUST)?;
                router.tile.build.labels.insert((x_coll + 3, y, z_exit), out_lbl);
                out_pts.push((x_coll + 3, y, z_exit));
                let gt = ((bit_reps + ray_reps + 1) * 2) as u32;
                max_coll_gt = max_coll_gt.max(gt);
            }
        }

        router.timing.record(NetTiming::new(
            &coll_prefix,
            (max_coll_gt / 2) as usize,
            0,
            (coll_z_max - coll_z_min).unsigned_abs() as usize,
            max_coll_gt,
        ));
        for &bi in &coll.bus_idxs {
            consumed.insert(bi);
        }

        if direct_ok {
            local_west_wires.push((plan.col_x_span[coll.ti], z_exit));
            if debug {
                eprintln!(
                    "  [directed] LOCAL collector #{ci} ({} buses -> {}.{}, x_coll={x_coll}, z={coll_z_min}..{coll_z_max}, delay={max_coll_gt} gt)",
                    coll.bus_idxs.len(),
                    prepared[coll.ti].spec.name,
                    coll.to_port
                );
            }
        } else {
            let x_tap = x_coll + 3;
            used_stub_xs.push(x_tap);
            let rep_bus = work_buses[widest_b_idx].clone();
            let v_idx = work_buses.len();
            work_buses.push(BusNetSpec {
                name: format!("vcoll{ci}_{}_{}", prepared[coll.ti].spec.name, coll.to_port),
                from_inst: rep_bus.from_inst,
                from_port: rep_bus.from_port,
                to_inst: prepared[coll.ti].spec.name.clone(),
                to_port: coll.to_port.clone(),
                weight: rep_bus.weight,
                mode: BusRouteMode::WireOr,
                src_offset: 0,
                dst_offset: 0,
                slice_width: Some(max_dst_w),
            });
            pre_src_overrides.insert(v_idx, (out_pts, Some(x_tap), Dir::East, true));
            added_virtual.push(v_idx);
            if debug {
                eprintln!(
                    "  [directed] REDUCED collector #{ci} ({} buses -> 1 virtual bus -> {}.{}, x_tap={x_tap}, z={coll_z_min}..{coll_z_max})",
                    coll.bus_idxs.len(),
                    prepared[coll.ti].spec.name,
                    coll.to_port
                );
            }
        }
    }

    // -------------------------------------------------------------------------
    // Pass 2: Column Multi-Sink Fanout Z-Trunks (1 or 2 West trunks per column!)
    // -------------------------------------------------------------------------
    let mut fanouts_by_col: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (idx, f) in plan.directed.fanouts.iter().enumerate() {
        fanouts_by_col.entry(f.c_dst).or_default().push(idx);
    }

    // Helper: check if any non-trunk West-entering channel bus pin on column `c_dst` sits inside `[z_lo, z_hi]`.
    let blocks_other_west = |router: &BoardRouter,
                             work_buses: &[BusNetSpec],
                             c_dst: usize,
                             trunk_bus_set: &BTreeSet<usize>,
                             z_lo: i32,
                             z_hi: i32|
     -> bool {
        raw_chan_indices.iter().any(|&obi| {
            if trunk_bus_set.contains(&obi) {
                return false;
            }
            let ob = &work_buses[obi];
            let oti = name_to_idx[&ob.to_inst];
            if plan.cols[oti] != c_dst {
                return false;
            }
            let oq = format!("{}.{}", prepared[oti].spec.name, ob.to_port);
            let opts = &router.tile.inputs[&oq];
            let od = infer_input_info(&router.tile, opts).entry_dir;
            let oz = opts[0].2;
            od == Dir::East && oz >= z_lo - 2 && oz <= z_hi + 2
        })
    };

    // Helper: count `y >= 0` West-facing VerticalControl inputs on column `c_dst`.
    let col_y0_west_vctl = |router: &BoardRouter, work_buses: &[BusNetSpec], c_dst: usize| -> i32 {
        let mut cnt = 0i32;
        for &vi in vctl_indices {
            let vb = &work_buses[vi];
            let vti = name_to_idx[&vb.to_inst];
            if plan.cols[vti] != c_dst {
                continue;
            }
            let vq = format!("{}.{}", prepared[vti].spec.name, vb.to_port);
            if let Some(vpts) = router.tile.inputs.get(&vq) {
                if !vpts.is_empty()
                    && vpts[0].1 >= 0
                    && infer_input_info(&router.tile, vpts).entry_dir == Dir::East
                {
                    cnt += 1;
                }
            }
        }
        cnt
    };

    // Helper: extract sink info `(bi, ti, dst_pts, width, z_dst)` for a `ColFanoutSpec`.
    let gather_sinks = |router: &BoardRouter,
                        f: &ColFanoutSpec,
                        work_buses: &[BusNetSpec]|
     -> Result<(Vec<(usize, usize, Vec<Point>, usize, i32)>, usize, usize), HdlError> {
        let src_q = format!("{}.{}", prepared[f.fi].spec.name, f.from_port);
        let src_len = router.tile.outputs[&src_q].len();
        let mut sinks = Vec::with_capacity(f.bus_idxs.len());
        let mut max_w = 0usize;
        let mut widest_bi = f.bus_idxs[0];
        for &bi in &f.bus_idxs {
            let bus = &work_buses[bi];
            let ti = name_to_idx[&bus.to_inst];
            let dst_q = format!("{}.{}", prepared[ti].spec.name, bus.to_port);
            let raw_dst = router.tile.inputs[&dst_q].clone();
            let (_, dw) = bus.resolve_ranges(src_len, raw_dst.len())?;
            let dpts = raw_dst[bus.dst_offset..bus.dst_offset + dw].to_vec();
            let zd = dpts[0].2;
            if dw > max_w {
                max_w = dw;
                widest_bi = bi;
            }
            sinks.push((bi, ti, dpts, dw, zd));
        }
        sinks.sort_by_key(|s| s.4);
        Ok((sinks, max_w, widest_bi))
    };

    for (c_dst, mut f_idxs) in fanouts_by_col {
        // Sort: adjacent/smaller trunk first (`outer`), larger/non-adjacent second (`inner`).
        f_idxs.sort_by_key(|&idx| {
            let f = &plan.directed.fanouts[idx];
            (!f.adjacent_src, f.bus_idxs.len(), idx)
        });
        let first_ti = name_to_idx[&work_buses[plan.directed.fanouts[f_idxs[0]].bus_idxs[0]].to_inst];
        let col_dst_min_x = plan.col_x_span[first_ti].0;

        if f_idxs.len() >= 2 {
            // Dual West Fanout Trunks (`T_outer` at `x_outer = col_dst_min_x - 32`, `T_inner` at `x_inner = col_dst_min_x - 16`)!
            let f_outer = &plan.directed.fanouts[f_idxs[0]];
            let f_inner = &plan.directed.fanouts[f_idxs[1]];
            let (outer_sinks, outer_max_w, outer_widest_bi) =
                gather_sinks(router, f_outer, work_buses)?;
            let (inner_sinks, inner_max_w, inner_widest_bi) =
                gather_sinks(router, f_inner, work_buses)?;

            let mut both_buses: BTreeSet<usize> = BTreeSet::new();
            both_buses.extend(f_outer.bus_idxs.iter().copied());
            both_buses.extend(f_inner.bus_idxs.iter().copied());

            let inner_z_min = inner_sinks.first().unwrap().4;
            let inner_z_max = inner_sinks.last().unwrap().4;
            let outer_z_min = outer_sinks.first().unwrap().4;
            let outer_z_max = outer_sinks.last().unwrap().4;
            let span_z_min = inner_z_min.min(outer_z_min);
            let span_z_max = inner_z_max.max(outer_z_max);

            let x_inner = col_dst_min_x - 16;
            let x_outer = col_dst_min_x - 32;
            let x_jog = col_dst_min_x - 3;
            let prev_col_max_x = plan
                .aabbs
                .iter()
                .enumerate()
                .filter(|&(m, _)| plan.cols[m] + 1 == c_dst)
                .map(|(_, a)| a.1 .0)
                .max()
                .unwrap_or(x_outer - 20);

            // Prefer `HubSouth` protruding end for `T_inner` when available (matches South-side
            // multi-fanout feeds like `rf.q0`), falling back to `HubNorth`!
            let inner_feed = if inner_z_max > outer_z_max + 2 {
                Some((inner_z_max, HubApproach::HubSouth, -1i32))
            } else if inner_z_min < outer_z_min - 2 {
                Some((inner_z_min, HubApproach::HubNorth, 1i32))
            } else {
                None
            };

            let outer_src_q = format!("{}.{}", prepared[f_outer.fi].spec.name, f_outer.from_port);
            let outer_src_pts = router.tile.outputs[&outer_src_q].clone();
            let y_base = inner_sinks[0].2[0].1;

            // Plan crossing Z positions for every `T_outer` sink overlapping `T_inner`.
            let inner_tap_zs: Vec<i32> = inner_sinks.iter().map(|s| s.4).collect();
            let mut planned_crossings: Vec<(usize, i32)> = Vec::new(); // (outer_sink_idx, z_cross)
            let mut dual_ok = inner_feed.is_some()
                && x_outer >= prev_col_max_x + 8
                && !blocks_other_west(router, work_buses, c_dst, &both_buses, span_z_min, span_z_max);

            if dual_ok {
                for (si, s) in outer_sinks.iter().enumerate() {
                    let zs = s.4;
                    if zs < inner_z_min - 2 || zs > inner_z_max + 2 {
                        continue; // passes strictly outside `T_inner` -> 0 crossings!
                    }
                    let mut chosen = None;
                    for off in [7, 8, 9, 10, 11, 12, 6, -7, -8, -9, -10, -11, -12, -6] {
                        let zc = zs + off;
                        if zc <= inner_z_min + 6 || zc >= inner_z_max - 6 {
                            continue;
                        }
                        let hits_tap = inner_tap_zs
                            .iter()
                            .any(|&zt| zt >= zc - 6 && zt <= zc + 8);
                        if hits_tap {
                            continue;
                        }
                        let hits_peer = planned_crossings
                            .iter()
                            .any(|&(_, pzc)| (pzc - zc).abs() < 16);
                        if hits_peer {
                            continue;
                        }
                        let j_lo = zs.min(zc) - 1;
                        let j_hi = zs.max(zc) + 1;
                        let jog_hits_tap = inner_tap_zs.iter().any(|&zt| zt >= j_lo && zt <= j_hi);
                        if jog_hits_tap {
                            continue;
                        }
                        chosen = Some(zc);
                        break;
                    }
                    if let Some(zc) = chosen {
                        planned_crossings.push((si, zc));
                    } else {
                        dual_ok = false;
                        break;
                    }
                }
            }

            if dual_ok {
                let (inner_feed_z, inner_app, inner_z_dir) = inner_feed.unwrap();
                let pre_x_blks = router.tile.build.cells.len();
                // Place all `even_odd_bus_cross` bridges along `x_inner`!
                let mut xing_eps: Vec<(usize, i32, Vec<Point>, Vec<Point>, Vec<Point>, Vec<Point>)> =
                    Vec::new();
                for (k, &(si, zc)) in planned_crossings.iter().enumerate() {
                    let x_w = outer_sinks[si].3;
                    let z_w = inner_max_w;
                    let (ci_p, co_p, oi_p, oo_p) = place_oriented_bus_cross(
                        router,
                        &format!("dfx{c_dst}_{k}_o"),
                        &format!("dfx{c_dst}_{k}_c"),
                        x_inner,
                        y_base,
                        zc,
                        x_w,
                        z_w,
                        1,
                        inner_z_dir,
                    )?;
                    xing_eps.push((si, zc, ci_p, co_p, oi_p, oo_p));
                    *pre_crossings_inserted += 1;
                }
                *pre_crossing_blocks += router.tile.build.cells.len().saturating_sub(pre_x_blks);
                used_stub_xs.push(x_inner);
                used_stub_xs.push(x_outer);
                used_stub_xs.push(x_jog);

                // 1) Emit `T_inner` along `x_inner`, stitching through all bridges, and tap straight East!
                let inner_lbl_base = format!("zfan_in_c{c_dst}_{}", f_inner.from_port);
                let mut inner_feed_pts = Vec::with_capacity(inner_max_w);
                for bit in 0..inner_max_w {
                    let y = y_base + 2 * bit as i32;
                    let lbl = format!("{inner_lbl_base}_{bit}");
                    router.on_auto((x_inner, y, inner_feed_z), DUST)?;
                    router
                        .tile
                        .build
                        .labels
                        .insert((x_inner, y, inner_feed_z), lbl.clone());
                    inner_feed_pts.push((x_inner, y, inner_feed_z));

                    let bit_taps: BTreeSet<i32> = inner_sinks
                        .iter()
                        .filter(|s| bit < s.3)
                        .map(|s| s.4)
                        .collect();
                    let z_far = if inner_z_dir > 0 {
                        *bit_taps.iter().next_back().unwrap_or(&inner_feed_z)
                    } else {
                        *bit_taps.iter().next().unwrap_or(&inner_feed_z)
                    };
                    let mut bit_xings: Vec<(i32, Point, Point)> = xing_eps
                        .iter()
                        .map(|(_, zc, _, _, oi, oo)| (*zc, oi[bit], oo[bit]))
                        .collect();
                    bit_xings.sort_by_key(|&(zc, _, _)| (zc - inner_feed_z) * inner_z_dir);
                    emit_z_ray_with_crossings(
                        router,
                        x_inner,
                        y,
                        inner_feed_z,
                        z_far,
                        inner_z_dir,
                        &bit_taps,
                        &bit_xings,
                        &lbl,
                    )?;
                }
                // Tap straight East from `x_inner` into every `T_inner` sink!
                for &(bi, _, ref dpts, dw, zd) in &inner_sinks {
                    let paths: Vec<Vec<Point>> = (0..dw)
                        .map(|b| vec![(x_inner, y_base + 2 * b as i32, zd), dpts[b]])
                        .collect();
                    router.route_bus(&format!("{}_tap", work_buses[bi].name), &paths, true, true)?;
                }

                // Register 1 virtual channel bus feeding `T_inner`!
                let rep_in = work_buses[inner_widest_bi].clone();
                let v_in_idx = work_buses.len();
                work_buses.push(BusNetSpec {
                    name: format!("vfan_c{c_dst}_{}_{}", prepared[f_inner.fi].spec.name, f_inner.from_port),
                    from_inst: prepared[f_inner.fi].spec.name.clone(),
                    from_port: f_inner.from_port.clone(),
                    to_inst: rep_in.to_inst,
                    to_port: rep_in.to_port,
                    weight: rep_in.weight,
                    mode: BusRouteMode::DirectChannel,
                    src_offset: 0,
                    dst_offset: 0,
                    slice_width: Some(inner_max_w),
                });
                pre_dst_overrides.insert(
                    v_in_idx,
                    (
                        inner_feed_pts.clone(),
                        inner_feed_pts,
                        inner_app,
                        Some(x_inner),
                        Dir::East,
                        false,
                    ),
                );
                added_virtual.push(v_in_idx);
                for &bi in &f_inner.bus_idxs {
                    consumed.insert(bi);
                }

                // 2) Emit `T_outer` along `x_outer` (preserving any shared `vctl` tap like `rhs_shamt`!)
                let outer_lbl_base = format!("zfan_out_c{c_dst}_{}", f_outer.from_port);
                let mut outer_tap_zs: BTreeSet<i32> = BTreeSet::new();
                let mut sink_tap_z: Vec<i32> = Vec::with_capacity(outer_sinks.len());
                for (si, s) in outer_sinks.iter().enumerate() {
                    let tz = planned_crossings
                        .iter()
                        .find(|&&(psi, _)| psi == si)
                        .map(|&(_, zc)| zc)
                        .unwrap_or(s.4);
                    outer_tap_zs.insert(tz);
                    sink_tap_z.push(tz);
                }

                // Check if `f_outer` is adjacent and whether any `vctl` shares its producer port.
                let sharing_vctls: Vec<usize> = vctl_indices
                    .iter()
                    .copied()
                    .filter(|&vi| {
                        name_to_idx[&work_buses[vi].from_inst] == f_outer.fi
                            && work_buses[vi].from_port == f_outer.from_port
                    })
                    .collect();
                let other_chan_on_outer = raw_chan_indices.iter().any(|&obi| {
                    !f_outer.bus_idxs.contains(&obi)
                        && name_to_idx[&work_buses[obi].from_inst] == f_outer.fi
                        && work_buses[obi].from_port == f_outer.from_port
                });

                let outer_feed_z = if f_outer.adjacent_src && !other_chan_on_outer {
                    outer_src_pts[0].2
                } else {
                    *outer_tap_zs.iter().next().unwrap()
                };
                outer_tap_zs.insert(outer_feed_z);

                let mut outer_feed_pts = Vec::with_capacity(outer_max_w);
                if f_outer.adjacent_src && !other_chan_on_outer {
                    // Feed `T_outer` directly from `f_outer.fi`!
                    let feed_start_pts: Vec<Point> = if !sharing_vctls.is_empty() {
                        let tx_vctl = plan.col_x_span[f_outer.fi].1 + 3;
                        let bar_paths: Vec<Vec<Point>> = (0..outer_src_pts.len())
                            .map(|b| {
                                let sp = outer_src_pts[b];
                                vec![sp, (tx_vctl + 1, sp.1, sp.2)]
                            })
                            .collect();
                        router.route_bus(
                            &format!("{outer_lbl_base}_vbar"),
                            &bar_paths,
                            true,
                            false,
                        )?;
                        used_stub_xs.push(tx_vctl);
                        let mut tx_use = tx_vctl;
                        if router
                            .tile
                            .build
                            .cells
                            .get(&(tx_use, outer_src_pts[0].1, outer_src_pts[0].2))
                            .is_some_and(|s| s.starts_with("minecraft:repeater"))
                        {
                            tx_use += 1;
                        }
                        for &vi in &sharing_vctls {
                            let vb = &work_buses[vi];
                            let vti = name_to_idx[&vb.to_inst];
                            let vdl = router.tile.inputs
                                [&format!("{}.{}", prepared[vti].spec.name, vb.to_port)]
                                .len();
                            let (sw, _) = vb.resolve_ranges(outer_src_pts.len(), vdl)?;
                            let vpts: Vec<Point> = outer_src_pts[vb.src_offset..vb.src_offset + sw]
                                .iter()
                                .map(|&p| (tx_use, p.1, p.2))
                                .collect();
                            shared_vctl_taps.insert(vi, vpts);
                        }
                        (0..outer_max_w)
                            .map(|b| (tx_vctl + 1, outer_src_pts[b].1, outer_src_pts[b].2))
                            .collect()
                    } else {
                        outer_src_pts[..outer_max_w].to_vec()
                    };
                    let feed_paths: Vec<Vec<Point>> = (0..outer_max_w)
                        .map(|b| {
                            let sp = feed_start_pts[b];
                            vec![sp, (x_outer - 1, sp.1, outer_feed_z)]
                        })
                        .collect();
                    router.route_bus(&format!("{outer_lbl_base}_feed"), &feed_paths, true, true)?;
                }

                for bit in 0..outer_max_w {
                    let y = y_base + 2 * bit as i32;
                    let lbl = format!("{outer_lbl_base}_{bit}");
                    router.on_auto((x_outer, y, outer_feed_z), DUST)?;
                    router
                        .tile
                        .build
                        .labels
                        .insert((x_outer, y, outer_feed_z), lbl.clone());
                    outer_feed_pts.push((x_outer, y, outer_feed_z));

                    let mut bit_taps: BTreeSet<i32> = BTreeSet::new();
                    bit_taps.insert(outer_feed_z);
                    for (si, s) in outer_sinks.iter().enumerate() {
                        if bit < s.3 {
                            bit_taps.insert(sink_tap_z[si]);
                        }
                    }
                    let z_lo = *bit_taps.iter().next().unwrap();
                    let z_hi = *bit_taps.iter().next_back().unwrap();
                    if z_lo < outer_feed_z {
                        emit_z_ray(router, x_outer, y, outer_feed_z, z_lo, -1, &bit_taps, false, 1, &lbl)?;
                    }
                    if z_hi > outer_feed_z {
                        emit_z_ray(router, x_outer, y, outer_feed_z, z_hi, 1, &bit_taps, false, 1, &lbl)?;
                    }
                }

                // Connect every `T_outer` sink (straight East if clear, or through its `even_odd_bus_cross` bridge + jog!).
                for (si, &(bi, _, ref dpts, dw, zd)) in outer_sinks.iter().enumerate() {
                    if let Some(&(_, zc, ref ci_p, ref co_p, _, _)) =
                        xing_eps.iter().find(|x| x.0 == si)
                    {
                        let pre_paths: Vec<Vec<Point>> = (0..dw)
                            .map(|b| {
                                let y = y_base + 2 * b as i32;
                                vec![(x_outer, y, zc), (ci_p[b].0 - 1, y, ci_p[b].2)]
                            })
                            .collect();
                        router.route_bus(
                            &format!("{}_xpre", work_buses[bi].name),
                            &pre_paths,
                            true,
                            true,
                        )?;
                        let post_paths: Vec<Vec<Point>> = (0..dw)
                            .map(|b| {
                                let y = y_base + 2 * b as i32;
                                let mut v = vec![co_p[b]];
                                push_dedup(&mut v, (x_jog, y, zc));
                                push_dedup(&mut v, (x_jog, y, zd));
                                push_dedup(&mut v, dpts[b]);
                                v
                            })
                            .collect();
                        router.route_bus(
                            &format!("{}_xpost", work_buses[bi].name),
                            &post_paths,
                            true,
                            true,
                        )?;
                    } else {
                        let paths: Vec<Vec<Point>> = (0..dw)
                            .map(|b| vec![(x_outer, y_base + 2 * b as i32, zd), dpts[b]])
                            .collect();
                        router.route_bus(&format!("{}_tap", work_buses[bi].name), &paths, true, true)?;
                    }
                }

                if !(f_outer.adjacent_src && !other_chan_on_outer) {
                    let rep_out = work_buses[outer_widest_bi].clone();
                    let v_out_idx = work_buses.len();
                    work_buses.push(BusNetSpec {
                        name: format!("vfan_c{c_dst}_{}_{}", prepared[f_outer.fi].spec.name, f_outer.from_port),
                        from_inst: prepared[f_outer.fi].spec.name.clone(),
                        from_port: f_outer.from_port.clone(),
                        to_inst: rep_out.to_inst,
                        to_port: rep_out.to_port,
                        weight: rep_out.weight,
                        mode: BusRouteMode::DirectChannel,
                        src_offset: 0,
                        dst_offset: 0,
                        slice_width: Some(outer_max_w),
                    });
                    pre_dst_overrides.insert(
                        v_out_idx,
                        (
                            outer_feed_pts.clone(),
                            outer_feed_pts,
                            HubApproach::HubNorth,
                            Some(x_outer),
                            Dir::East,
                            false,
                        ),
                    );
                    added_virtual.push(v_out_idx);
                }
                for &bi in &f_outer.bus_idxs {
                    consumed.insert(bi);
                }
                if debug {
                    eprintln!(
                        "  [directed] DUAL West fanout trunks on col {c_dst}: outer={} ({} sinks, x={x_outer}) + inner={} ({} sinks, x={x_inner}), {} crossings",
                        prepared[f_outer.fi].spec.name,
                        outer_sinks.len(),
                        prepared[f_inner.fi].spec.name,
                        inner_sinks.len(),
                        planned_crossings.len()
                    );
                }
                continue;
            }
            // If dual-trunk didn't fit cleanly, fall through to try single-trunk for the first one.
            f_idxs.truncate(1);
        }

        // Single West Fanout Trunk on column `c_dst`.
        let f = &plan.directed.fanouts[f_idxs[0]];
        let (sinks, max_w, widest_bi) = gather_sinks(router, f, work_buses)?;
        let trunk_bus_set: BTreeSet<usize> = f.bus_idxs.iter().copied().collect();
        let z_min = sinks.first().unwrap().4;
        let z_max = sinks.last().unwrap().4;
        if blocks_other_west(router, work_buses, c_dst, &trunk_bus_set, z_min, z_max) {
            if debug {
                eprintln!(
                    "  [directed] skip single fanout trunk col {c_dst} from {}.{} (blocks other West pin)",
                    prepared[f.fi].spec.name, f.from_port
                );
            }
            continue;
        }
        let vctl_cnt = col_y0_west_vctl(router, work_buses, c_dst);
        let vpad = if vctl_cnt > 0 { 2 * vctl_cnt + 4 } else { 0 };
        let mut x_trunk = col_dst_min_x - 4 - vpad;
        while used_stub_xs.iter().any(|&u| (u - x_trunk).abs() < 3) {
            x_trunk -= 1;
        }
        let src_q = format!("{}.{}", prepared[f.fi].spec.name, f.from_port);
        let src_pts = router.tile.outputs[&src_q].clone();
        let y_base = sinks[0].2[0].1;

        let other_chan: Vec<usize> = raw_chan_indices
            .iter()
            .copied()
            .filter(|&obi| {
                !f.bus_idxs.contains(&obi)
                    && !consumed.contains(&obi)
                    && name_to_idx[&work_buses[obi].from_inst] == f.fi
                    && work_buses[obi].from_port == f.from_port
            })
            .collect();
        let sharing_vctls: Vec<usize> = vctl_indices
            .iter()
            .copied()
            .filter(|&vi| {
                !shared_vctl_taps.contains_key(&vi)
                    && name_to_idx[&work_buses[vi].from_inst] == f.fi
                    && work_buses[vi].from_port == f.from_port
            })
            .collect();

        // Check if non-trunk West pins on `c_dst` lie strictly North of `z_min` (so we enter from South!).
        let has_west_pins_north = raw_chan_indices.iter().any(|&obi| {
            if trunk_bus_set.contains(&obi) {
                return false;
            }
            let ob = &work_buses[obi];
            let oti = name_to_idx[&ob.to_inst];
            if plan.cols[oti] != c_dst {
                return false;
            }
            let oq = format!("{}.{}", prepared[oti].spec.name, ob.to_port);
            let opts = &router.tile.inputs[&oq];
            infer_input_info(&router.tile, opts).entry_dir == Dir::East && opts[0].2 < z_min
        });

        let adjacent_local_ok = f.adjacent_src && x_trunk >= plan.col_x_span[f.fi].1 + 8 + 4 * (other_chan.len() as i32);
        used_stub_xs.push(x_trunk);

        let trunk_lbl = format!("zfan_c{c_dst}_{}_{}", prepared[f.fi].spec.name, f.from_port);
        let (z_feed, feed_app) = if adjacent_local_ok {
            (src_pts[0].2, HubApproach::Direct)
        } else if has_west_pins_north {
            (z_max, HubApproach::HubSouth)
        } else {
            (z_min, HubApproach::HubNorth)
        };

        if adjacent_local_ok {
            let feed_from: Vec<Point> = if !other_chan.is_empty() || !sharing_vctls.is_empty() {
                // Build a compact horizontal fanout bar outside `col_src_max_x` for the other consumer(s),
                // then continue straight East into `x_trunk`!
                let mut cur_tx = plan.col_x_span[f.fi].1 + 3;
                let n_extra = other_chan.len() + sharing_vctls.len();
                let mut tap_xs = Vec::with_capacity(n_extra);
                for _ in 0..n_extra {
                    while used_stub_xs.iter().any(|&u| (u - cur_tx).abs() < 4) {
                        cur_tx += 1;
                    }
                    tap_xs.push(cur_tx);
                    cur_tx += 4;
                }
                let bar_end = *tap_xs.last().unwrap() + 1;
                let bar_paths: Vec<Vec<Point>> = src_pts
                    .iter()
                    .map(|&sp| vec![sp, (bar_end, sp.1, sp.2)])
                    .collect();
                router.route_bus(&format!("{trunk_lbl}_sbar"), &bar_paths, true, false)?;

                let mut slot = 0usize;
                for &obi in &other_chan {
                    let mut tx = tap_xs[slot];
                    slot += 1;
                    if router
                        .tile
                        .build
                        .cells
                        .get(&(tx, src_pts[0].1, src_pts[0].2))
                        .is_some_and(|s| s.starts_with("minecraft:repeater"))
                    {
                        tx += 1;
                    }
                    used_stub_xs.push(tx);
                    let ob = &work_buses[obi];
                    let oti = name_to_idx[&ob.to_inst];
                    let odl = router.tile.inputs
                        [&format!("{}.{}", prepared[oti].spec.name, ob.to_port)]
                        .len();
                    let (sw, _) = ob.resolve_ranges(src_pts.len(), odl)?;
                    let tpts: Vec<Point> = src_pts[ob.src_offset..ob.src_offset + sw]
                        .iter()
                        .map(|&p| (tx, p.1, p.2))
                        .collect();
                    pre_src_overrides.insert(obi, (tpts, Some(tx), Dir::East, true));
                }
                for &vi in &sharing_vctls {
                    let mut tx = tap_xs[slot];
                    slot += 1;
                    if router
                        .tile
                        .build
                        .cells
                        .get(&(tx, src_pts[0].1, src_pts[0].2))
                        .is_some_and(|s| s.starts_with("minecraft:repeater"))
                    {
                        tx += 1;
                    }
                    used_stub_xs.push(tx);
                    let vb = &work_buses[vi];
                    let vti = name_to_idx[&vb.to_inst];
                    let vdl = router.tile.inputs
                        [&format!("{}.{}", prepared[vti].spec.name, vb.to_port)]
                        .len();
                    let (sw, _) = vb.resolve_ranges(src_pts.len(), vdl)?;
                    let vpts: Vec<Point> = src_pts[vb.src_offset..vb.src_offset + sw]
                        .iter()
                        .map(|&p| (tx, p.1, p.2))
                        .collect();
                    shared_vctl_taps.insert(vi, vpts);
                }
                (0..max_w)
                    .map(|b| (bar_end, src_pts[b].1, src_pts[b].2))
                    .collect()
            } else {
                src_pts[..max_w].to_vec()
            };
            let feed_paths: Vec<Vec<Point>> = (0..max_w)
                .map(|b| vec![feed_from[b], (x_trunk - 1, feed_from[b].1, z_feed)])
                .collect();
            router.route_bus(&format!("{trunk_lbl}_feed"), &feed_paths, true, true)?;
        }

        let mut feed_pts = Vec::with_capacity(max_w);
        for bit in 0..max_w {
            let y = y_base + 2 * bit as i32;
            let lbl = format!("{trunk_lbl}_{bit}");
            router.on_auto((x_trunk, y, z_feed), DUST)?;
            router.tile.build.labels.insert((x_trunk, y, z_feed), lbl.clone());
            feed_pts.push((x_trunk, y, z_feed));

            let mut bit_taps: BTreeSet<i32> = sinks
                .iter()
                .filter(|s| bit < s.3)
                .map(|s| s.4)
                .collect();
            bit_taps.insert(z_feed);
            let blo = *bit_taps.iter().next().unwrap();
            let bhi = *bit_taps.iter().next_back().unwrap();
            if blo < z_feed {
                emit_z_ray(router, x_trunk, y, z_feed, blo, -1, &bit_taps, false, 1, &lbl)?;
            }
            if bhi > z_feed {
                emit_z_ray(router, x_trunk, y, z_feed, bhi, 1, &bit_taps, false, 1, &lbl)?;
            }
        }
        for &(bi, _, ref dpts, dw, zd) in &sinks {
            let paths: Vec<Vec<Point>> = (0..dw)
                .map(|b| vec![(x_trunk, y_base + 2 * b as i32, zd), dpts[b]])
                .collect();
            router.route_bus(&format!("{}_tap", work_buses[bi].name), &paths, true, true)?;
        }

        if !adjacent_local_ok {
            let rep_b = work_buses[widest_bi].clone();
            let v_idx = work_buses.len();
            work_buses.push(BusNetSpec {
                name: format!("vfan_c{c_dst}_{}_{}", prepared[f.fi].spec.name, f.from_port),
                from_inst: prepared[f.fi].spec.name.clone(),
                from_port: f.from_port.clone(),
                to_inst: rep_b.to_inst,
                to_port: rep_b.to_port,
                weight: rep_b.weight,
                mode: BusRouteMode::DirectChannel,
                src_offset: 0,
                dst_offset: 0,
                slice_width: Some(max_w),
            });
            pre_dst_overrides.insert(
                v_idx,
                (
                    feed_pts.clone(),
                    feed_pts,
                    feed_app,
                    Some(x_trunk),
                    Dir::East,
                    false,
                ),
            );
            added_virtual.push(v_idx);
        }
        for &bi in &f.bus_idxs {
            consumed.insert(bi);
        }
        if debug {
            eprintln!(
                "  [directed] {} fanout trunk col {c_dst} from {}.{} ({} sinks, x={x_trunk}, z={z_min}..{z_max})",
                if adjacent_local_ok { "LOCAL" } else { "REDUCED" },
                prepared[f.fi].spec.name,
                f.from_port,
                sinks.len()
            );
        }
    }

    // -------------------------------------------------------------------------
    // Pass 3: Adjacent-Column 1-to-1 Local Direct Buses
    // -------------------------------------------------------------------------
    for &bi in &plan.directed.local_direct {
        if consumed.contains(&bi) || pre_src_overrides.contains_key(&bi) {
            continue;
        }
        let bus = &work_buses[bi];
        let fi = name_to_idx[&bus.from_inst];
        let ti = name_to_idx[&bus.to_inst];
        let src_q = format!("{}.{}", prepared[fi].spec.name, bus.from_port);
        let dst_q = format!("{}.{}", prepared[ti].spec.name, bus.to_port);
        let raw_src = router.tile.outputs[&src_q].clone();
        let raw_dst = router.tile.inputs[&dst_q].clone();
        let (sw, dw) = bus.resolve_ranges(raw_src.len(), raw_dst.len())?;
        let spts = &raw_src[bus.src_offset..bus.src_offset + sw];
        let dpts = &raw_dst[bus.dst_offset..bus.dst_offset + dw];
        let sx = spts[0].0;
        let dx = dpts[0].0;
        let sz = spts[0].2;
        let dz = dpts[0].2;
        if dx < sx + 3 {
            continue;
        }
        if sz == dz {
            let paths: Vec<Vec<Point>> = (0..sw).map(|b| vec![spts[b], dpts[b]]).collect();
            if local_bus_path_clear(&router.tile, &paths) {
                router.route_bus(&bus.name, &paths, true, true)?;
                local_east_wires.push((plan.col_x_span[fi], sz));
                local_west_wires.push((plan.col_x_span[ti], dz));
                consumed.insert(bi);
                if debug {
                    eprintln!("  [directed] LOCAL straight {}: ({sx},{sz}) -> ({dx},{dz})", bus.name);
                }
            }
        } else if (sz - dz).abs() >= 2 {
            // Ensure this vertical jog inside the source column's East corridor will not cross
            // any unconsumed sibling East-exiting output pin from the SAME column `cols[fi]`!
            let j_lo = sz.min(dz) - 2;
            let j_hi = sz.max(dz) + 2;
            let crosses_sibling_east = raw_chan_indices.iter().any(|&obi| {
                if obi == bi || consumed.contains(&obi) {
                    return false;
                }
                let ob = &work_buses[obi];
                let ofi = name_to_idx[&ob.from_inst];
                if plan.cols[ofi] != plan.cols[fi] {
                    return false;
                }
                let oq = format!("{}.{}", prepared[ofi].spec.name, ob.from_port);
                let opts = &router.tile.outputs[&oq];
                let od = infer_output_dir(&router.tile, opts, plan.aabbs[ofi]);
                let oz = opts[0].2;
                od == Dir::East && oz >= j_lo && oz <= j_hi
            });
            if crosses_sibling_east {
                continue;
            }
            let x_lo = (plan.col_x_span[fi].1 + 3).max(sx + 2);
            let x_hi = (plan.col_x_span[ti].0 - 3).min(dx - 2);
            if x_lo <= x_hi {
                let mut routed = false;
                for x_jog in x_lo..=x_hi {
                    if used_stub_xs.iter().any(|&u| (u - x_jog).abs() < 3) {
                        continue;
                    }
                    let paths: Vec<Vec<Point>> = (0..sw)
                        .map(|b| {
                            let y = spts[b].1;
                            vec![spts[b], (x_jog, y, sz), (x_jog, y, dz), dpts[b]]
                        })
                        .collect();
                    if local_bus_path_clear(&router.tile, &paths) {
                        router.route_bus(&bus.name, &paths, true, true)?;
                        local_east_wires.push((plan.col_x_span[fi], sz));
                        local_west_wires.push((plan.col_x_span[ti], dz));
                        used_stub_xs.push(x_jog);
                        consumed.insert(bi);
                        routed = true;
                        if debug {
                            eprintln!(
                                "  [directed] LOCAL jog {}: ({sx},{sz}) -> x={x_jog} -> ({dx},{dz})",
                                bus.name
                            );
                        }
                        break;
                    }
                }
                let _ = routed;
            }
        }
    }

    let _ = pre_routed_bits;
    let mut remaining: Vec<usize> = raw_chan_indices
        .iter()
        .copied()
        .filter(|bi| !consumed.contains(bi))
        .collect();
    remaining.extend(added_virtual);
    if debug {
        eprintln!(
            "  [directed] reduced {} channel buses -> {} remaining channel buses!",
            raw_chan_indices.len(),
            remaining.len()
        );
    }
    Ok(remaining)
}

fn synthesize_candidate(
    plan: &CandidatePlacement,
    prepared: &[PreparedMacro],
    name_to_idx: &BTreeMap<String, usize>,
    buses: &[BusNetSpec],
) -> Result<EvaluatedCandidate, HdlError> {
    let mut router = BoardRouter::new();
    let mut placements = BTreeMap::new();

    for (i, m) in prepared.iter().enumerate() {
        router.place(&m.spec.name, &m.tile, plan.origins[i])?;
        placements.insert(m.spec.name.clone(), plan.origins[i]);
    }
    if plan.kind != TopologyKind::Compact2DCavityGrid && !router.planner.overlaps().is_empty() {
        return Err(err(format!(
            "candidate {} had macro AABB overlaps",
            plan.kind.name()
        )));
    }
    if plan.kind == TopologyKind::Compact2DCavityGrid {
        // For voxel-exact 3D cavity placements, allow coarse AABB overlap ONLY when actual cells
        // of every pair of overlapping macros maintain >= 3-block XZ electrical clearance!
        for i in 0..prepared.len() {
            for j in (i + 1)..prepared.len() {
                if !boxes_overlap_padded(plan.aabbs[i], plan.aabbs[j], 2) {
                    continue;
                }
                let oi = plan.origins[i];
                let oj = plan.origins[j];
                let mut cells_j: HashSet<Point> = HashSet::new();
                for &(lx, ly, lz) in prepared[j].tile.build.cells.keys() {
                    cells_j.insert((lx + oj.0, ly + oj.1, lz + oj.2));
                }
                for &(lx, ly, lz) in prepared[i].tile.build.cells.keys() {
                    let (wx, wy, wz) = (lx + oi.0, ly + oi.1, lz + oi.2);
                    for ddx in -2..=2 {
                        for ddy in -1..=1 {
                            for ddz in -2..=2 {
                                if cells_j.contains(&(wx + ddx, wy + ddy, wz + ddz)) {
                                    return Err(err(format!(
                                        "candidate {} had voxel clearance violation between {} and {} near ({wx},{wy},{wz})",
                                        plan.kind.name(),
                                        prepared[i].spec.name,
                                        prepared[j].spec.name,
                                    )));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let macro_blocks = router.tile.build.cells.len();

    // Separate channel buses (`DirectChannel`, `WireOr`, `AutoCross`) from `VerticalControl`.
    let mut raw_chan_indices: Vec<usize> = Vec::new();
    let mut vctl_indices: Vec<usize> = Vec::new();
    for (idx, b) in buses.iter().enumerate() {
        if b.mode == BusRouteMode::VerticalControl {
            vctl_indices.push(idx);
        } else {
            raw_chan_indices.push(idx);
        }
    }

    // Track allocated vertical-stub X coordinates globally so no two stubs ever collide.
    let mut used_stub_xs: Vec<i32> = Vec::new();
    // Shared VerticalControl taps (populated both by directed local trunks and Phase 3a fanouts).
    let mut shared_vctl_taps: BTreeMap<usize, Vec<Point>> = BTreeMap::new();

    // -------------------------------------------------------------------------
    // Phase 2.5: Directed Physical Network Pre-Router (`CompactMultiBankGrid`):
    //   1) Column Wire-OR Z-Collectors (merges K sources in one column -> 1 virtual bus or local direct)
    //   2) Column Multi-Sink Fanout Z-Trunks (1 producer -> K sinks in one column, dual-trunk crossing-safe)
    //   3) Adjacent-Column 1-to-1 Local Direct Buses (direct inter-column corridor jog, 0 perimeter tracks!)
    // -------------------------------------------------------------------------
    let orig_bus_count = buses.len();
    let mut work_buses: Vec<BusNetSpec> = buses.to_vec();
    let mut pre_src_overrides: BTreeMap<usize, (Vec<Point>, Option<i32>, Dir, bool)> =
        BTreeMap::new();
    let mut pre_dst_overrides: BTreeMap<
        usize,
        (Vec<Point>, Vec<Point>, HubApproach, Option<i32>, Dir, bool),
    > = BTreeMap::new();
    let mut pre_routed_bits = 0usize;
    let mut pre_crossings_inserted = 0usize;
    let mut pre_crossing_blocks = 0usize;
    // Record `(col_x_span, z)` of locally-routed horizontal West-entering and East-exiting wires
    // so `assign_channels` and `would_twist` never send a channel stub across a local straight wire!
    let mut local_west_wires: Vec<((i32, i32), i32)> = Vec::new();
    let mut local_east_wires: Vec<((i32, i32), i32)> = Vec::new();

    let chan_indices: Vec<usize> = if plan.kind.is_compact_grid()
        && (!plan.directed.collectors.is_empty()
            || !plan.directed.fanouts.is_empty()
            || !plan.directed.local_direct.is_empty())
    {
        synthesize_directed_networks(
            &mut router,
            plan,
            prepared,
            name_to_idx,
            &raw_chan_indices,
            &vctl_indices,
            &mut work_buses,
            &mut pre_src_overrides,
            &mut pre_dst_overrides,
            &mut shared_vctl_taps,
            &mut used_stub_xs,
            &mut pre_routed_bits,
            &mut pre_crossings_inserted,
            &mut pre_crossing_blocks,
            &mut local_west_wires,
            &mut local_east_wires,
        )?
    } else {
        raw_chan_indices
    };
    let buses = &work_buses;

    // Global board macro Z bounds.
    let board_min_z = plan.aabbs.iter().map(|a| a.0 .2).min().unwrap_or(0);
    let board_max_z = plan.aabbs.iter().map(|a| a.1 .2).max().unwrap_or(0);

    // -------------------------------------------------------------------------
    // Phase 3a: Build shared output fanout trunks for any producer port with >= 2 consumers
    //           (including VerticalControl buses sharing a channel-routed producer port!).
    //           (Single-consumer output stub X coordinates are assigned AFTER channel selection
    //            using exact pin-ordering so parallel macro leads never cross!)
    // -------------------------------------------------------------------------
    let mut fanout_groups: BTreeMap<(usize, String), Vec<usize>> = BTreeMap::new();
    for &b_idx in &chan_indices {
        if pre_src_overrides.contains_key(&b_idx) {
            continue;
        }
        let bus = &buses[b_idx];
        let fi = name_to_idx[&bus.from_inst];
        fanout_groups
            .entry((fi, bus.from_port.clone()))
            .or_default()
            .push(b_idx);
    }
    // Any VerticalControl bus that shares a producer port with a channel bus joins that fanout trunk!
    for &b_idx in &vctl_indices {
        if shared_vctl_taps.contains_key(&b_idx) {
            continue;
        }
        let bus = &buses[b_idx];
        let fi = name_to_idx[&bus.from_inst];
        if let Some(group) = fanout_groups.get_mut(&(fi, bus.from_port.clone())) {
            group.push(b_idx);
        }
    }

    // Map `bus_idx -> (tap_pts, fixed_x_out_opt, out_dir, from_fanout_trunk)`
    let mut src_taps: BTreeMap<usize, (Vec<Point>, Option<i32>, Dir, bool)> =
        pre_src_overrides.clone();
    // Record `(chan_bus_idxs, avail_tap_xs)` for every multi-fanout trunk so we can assign exact
    // concentrically nested `tap_xs` AFTER final `channel` and `x_in` coordinates are known!
    let mut fanout_trunk_pools: Vec<(Vec<usize>, Vec<i32>)> = Vec::new();
    // Pre-count single-fanout outputs per `(col_x_span, out_dir)` so multi-fanout trunks start
    // strictly OUTSIDE single-fanout exit stubs (preventing fanout vertical stubs from crossing
    // a sibling output port's horizontal exit wire on the same macro face, e.g. `rf.q0` vs `rf.q1`!).
    let mut single_out_count: BTreeMap<((i32, i32), i32), i32> = BTreeMap::new();
    for ((fi, port), group_buses) in &fanout_groups {
        if group_buses.len() == 1 {
            let qport = format!("{}.{}", prepared[*fi].spec.name, port);
            let pts = &router.tile.outputs[&qport];
            let od = infer_output_dir(&router.tile, pts, plan.aabbs[*fi]);
            let dk = if od == Dir::West { -1 } else { 1 };
            *single_out_count.entry((plan.col_x_span[*fi], dk)).or_default() += 1;
        }
    }
    for ((fi, port), group_buses) in &fanout_groups {
        let qport = format!("{}.{}", prepared[*fi].spec.name, port);
        let full_src_pts = router.tile.outputs[&qport].clone();
        let out_dir = infer_output_dir(&router.tile, &full_src_pts, plan.aabbs[*fi]);
        let src_x0 = full_src_pts[0].0;
        let src_z0 = full_src_pts[0].2;
        // Directional clearance for fanout trunks: only clear same-column siblings whose Z
        // interval actually lies in the channel direction(s) this fanout's consumers go!
        // A consumer whose pin is within `[-16..]` of `src_z0` (not far North of this macro's
        // North face) routes South by default unless forced North, so don't detour past a
        // wide sibling sitting far North (e.g. a folded North memory bank).
        let mut fan_goes_south = false;
        let mut fan_goes_north = false;
        let fi_z_min = plan.aabbs[*fi].0 .2;
        let fi_z_max = plan.aabbs[*fi].1 .2;
        for &bi in group_buses {
            let ti = name_to_idx[&buses[bi].to_inst];
            let dq = format!("{}.{}", prepared[ti].spec.name, buses[bi].to_port);
            let dz = router.tile.inputs[&dq][buses[bi].dst_offset].2;
            if dz >= fi_z_min - 8 {
                fan_goes_south = true;
            }
            if dz < fi_z_min - 8 && dz < src_z0 - 16 {
                fan_goes_north = true;
            }
            if dz > fi_z_max + 8 {
                fan_goes_south = true;
            }
        }
        if !fan_goes_south && !fan_goes_north {
            fan_goes_south = true;
        }
        let col_max_x = {
            let mut mx = plan.aabbs[*fi].1 .0.max(src_x0);
            if fan_goes_south {
                mx = mx.max(directional_face_bound(plan, *fi, src_x0, src_z0, 1, true));
            }
            if fan_goes_north {
                mx = mx.max(directional_face_bound(plan, *fi, src_x0, src_z0, 1, false));
            }
            mx
        };
        let col_min_x = {
            let mut mn = plan.aabbs[*fi].0 .0.min(src_x0);
            if fan_goes_south {
                mn = mn.min(directional_face_bound(plan, *fi, src_x0, src_z0, -1, true));
            }
            if fan_goes_north {
                mn = mn.min(directional_face_bound(plan, *fi, src_x0, src_z0, -1, false));
            }
            mn
        };

        let slice_src = |tile: &Tile, b_idx: usize, pts: &[Point]| -> Vec<Point> {
            let bus = &buses[b_idx];
            let ti = name_to_idx[&bus.to_inst];
            let dst_len =
                tile.inputs[&format!("{}.{}", prepared[ti].spec.name, bus.to_port)].len();
            let (sw, _) = bus.resolve_ranges(pts.len(), dst_len).unwrap();
            pts[bus.src_offset..bus.src_offset + sw].to_vec()
        };

        if group_buses.len() == 1 {
            let b_idx = group_buses[0];
            let pts = slice_src(&router.tile, b_idx, &full_src_pts);
            src_taps.insert(b_idx, (pts, None, out_dir, false));
        } else {
            // Multi-fanout producer: extend a clean horizontal fanout dust spine outside `col_max_x`
            // (or `col_min_x` if West) and allocate spaced tap X coordinates (`ΔX >= 4`), leaving
            // room inside for any single-fanout sibling outputs on the same column face!
            let step_x = if out_dir == Dir::West { -1 } else { 1 };
            let sibling_reserve = single_out_count
                .get(&(plan.col_x_span[*fi], step_x))
                .copied()
                .unwrap_or(0)
                * 4;
            let mut tap_xs = Vec::with_capacity(group_buses.len());
            let grid_aisle = if plan.kind.is_compact_grid() {
                2
            } else {
                0
            };
            // Reserve a clear East tower alley if macro `*fi` has `y >= 0` East-exiting
            // VerticalControl outputs lying along this fanout's South/North stub ray!
            let mut east_vctl_alley = 0i32;
            if step_x > 0 {
                let mut v_bits = 0i32;
                for &vbi in &vctl_indices {
                    let vb = &buses[vbi];
                    if name_to_idx[&vb.from_inst] != *fi {
                        continue;
                    }
                    let vq = format!("{}.{}", prepared[*fi].spec.name, vb.from_port);
                    if let Some(vpts) = router.tile.outputs.get(&vq) {
                        if !vpts.is_empty()
                            && vpts[0].1 >= 0
                            && infer_output_dir(&router.tile, vpts, plan.aabbs[*fi]) == Dir::East
                        {
                            let hits_ray = (fan_goes_south && vpts[0].2 >= src_z0 - 2)
                                || (fan_goes_north && vpts[0].2 <= src_z0 + 2);
                            if hits_ray {
                                v_bits += vpts.len() as i32;
                            }
                        }
                    }
                }
                if v_bits >= 4 {
                    east_vctl_alley = 22;
                } else if v_bits > 0 {
                    east_vctl_alley = 10;
                }
            }
            let mut cur_x = if step_x > 0 {
                col_max_x + 3 + grid_aisle + sibling_reserve + east_vctl_alley
            } else {
                col_min_x - 3 - grid_aisle - sibling_reserve
            };
            for _ in 0..group_buses.len() {
                while used_stub_xs.iter().any(|&u| (u - cur_x).abs() < 4) {
                    cur_x += step_x;
                }
                tap_xs.push(cur_x);
                cur_x += step_x * 4;
            }
            let tip_x = *tap_xs.last().unwrap() + step_x;
            let bit_paths: Vec<Vec<Point>> = full_src_pts
                .iter()
                .map(|&p| vec![p, (tip_x, p.1, p.2)])
                .collect();
            let trunk_name = format!("fan_{}_{}", prepared[*fi].spec.name, port);
            router.route_bus(&trunk_name, &bit_paths, true, false)?;

            // Order fanout taps (preliminary, refined after `x_in` allocation for exact nesting).
            // Place any VerticalControl tap at the outermost end of the trunk so it stays clear of channel stubs.
            let mut ordered_group = group_buses.clone();
            ordered_group.sort_by(|&a, &b| {
                let va = buses[a].mode == BusRouteMode::VerticalControl;
                let vb = buses[b].mode == BusRouteMode::VerticalControl;
                let ta = name_to_idx[&buses[a].to_inst];
                let tb = name_to_idx[&buses[b].to_inst];
                let xa = plan.col_x_span[ta].0;
                let xb = plan.col_x_span[tb].0;
                let za = router.tile.inputs
                    [&format!("{}.{}", prepared[ta].spec.name, buses[a].to_port)][0]
                    .2;
                let zb = router.tile.inputs
                    [&format!("{}.{}", prepared[tb].spec.name, buses[b].to_port)][0]
                    .2;
                va.cmp(&vb).then_with(|| {
                    if step_x > 0 {
                        xb.cmp(&xa).then_with(|| za.abs().cmp(&zb.abs()).reverse())
                    } else {
                        xa.cmp(&xb).then_with(|| za.abs().cmp(&zb.abs()).reverse())
                    }
                })
            });

            // Verify each tap X sits on a DUST cell (not an auto-inserted repeater); nudge +step_x if needed.
            let y0 = full_src_pts[0].1;
            let z0 = full_src_pts[0].2;
            let mut chan_pool_buses = Vec::new();
            let mut chan_pool_xs = Vec::new();
            for (k, &b_idx) in ordered_group.iter().enumerate() {
                let mut tx = tap_xs[k];
                if router
                    .tile
                    .build
                    .cells
                    .get(&(tx, y0, z0))
                    .is_some_and(|s| s.starts_with("minecraft:repeater"))
                {
                    tx += step_x;
                }
                used_stub_xs.push(tx);
                let tapped: Vec<Point> = full_src_pts.iter().map(|&p| (tx, p.1, p.2)).collect();
                let pts = slice_src(&router.tile, b_idx, &tapped);
                if buses[b_idx].mode == BusRouteMode::VerticalControl {
                    shared_vctl_taps.insert(b_idx, pts);
                } else {
                    chan_pool_buses.push(b_idx);
                    chan_pool_xs.push(tx);
                    src_taps.insert(b_idx, (pts, Some(tx), out_dir, true));
                }
            }
            if chan_pool_buses.len() > 1 {
                fanout_trunk_pools.push((chan_pool_buses, chan_pool_xs));
            }
        }
    }

    // -------------------------------------------------------------------------
    // Phase 3b: Build shared input Wire-OR hubs (1-hub for <=3 drivers, N-way spine for >=4 drivers!)
    //           supporting full-width and sub-width WireOr drivers cleanly!
    // -------------------------------------------------------------------------
    let mut dst_groups: BTreeMap<(usize, String), Vec<usize>> = BTreeMap::new();
    for &b_idx in &chan_indices {
        if pre_dst_overrides.contains_key(&b_idx) {
            continue;
        }
        let bus = &buses[b_idx];
        let ti = name_to_idx[&bus.to_inst];
        dst_groups
            .entry((ti, bus.to_port.clone()))
            .or_default()
            .push(b_idx);
    }

    // Map `bus_idx -> (dst_pts, hub_pts, approach, fixed_x_in_opt, dst_entry_dir, multi_reader_floor)`
    let mut dst_entries: BTreeMap<
        usize,
        (Vec<Point>, Vec<Point>, HubApproach, Option<i32>, Dir, bool),
    > = pre_dst_overrides.clone();
    // Record `(side_bus_idxs, avail_hub_xs)` for every `N >= 4` Wire-OR spine half (`HubNorth` / `HubSouth`)
    // so we can re-pair `hub_xs` using ACTUAL final `bp.x_out` for 100% concentric nesting!
    let mut wire_or_hub_pools: Vec<(Vec<usize>, Vec<i32>)> = Vec::new();

    for ((ti, port), group_buses) in &dst_groups {
        let qport = format!("{}.{}", prepared[*ti].spec.name, port);
        let full_dst_pts = router.tile.inputs[&qport].clone();
        let info = infer_input_info(&router.tile, &full_dst_pts);
        let needs_hub = group_buses.len() > 1
            || group_buses
                .iter()
                .any(|&idx| buses[idx].mode == BusRouteMode::WireOr);
        let col_min_x = plan.col_x_span[*ti].0;
        let col_max_x = plan.col_x_span[*ti].1;

        let slice_dst = |tile: &Tile, b_idx: usize, pts: &[Point]| -> Vec<Point> {
            let bus = &buses[b_idx];
            let fi = name_to_idx[&bus.from_inst];
            let src_len =
                tile.outputs[&format!("{}.{}", prepared[fi].spec.name, bus.from_port)].len();
            let (_, dw) = bus.resolve_ranges(src_len, pts.len()).unwrap();
            pts[bus.dst_offset..bus.dst_offset + dw].to_vec()
        };

        if !needs_hub {
            let b_idx = group_buses[0];
            let dst_pts = slice_dst(&router.tile, b_idx, &full_dst_pts);
            dst_entries.insert(
                b_idx,
                (
                    dst_pts,
                    Vec::new(),
                    HubApproach::Direct,
                    None,
                    info.entry_dir,
                    info.multi_reader_floor,
                ),
            );
        } else if group_buses.len() <= 3 {
            // Compact single Wire-OR dust hub strictly outside `col_min_x` (West entry) or `col_max_x` (East entry).
            let approach_step_x = if info.entry_dir == Dir::West { 1 } else { -1 };
            let x_hub = if approach_step_x < 0 {
                let mut x = (full_dst_pts[0].0 - 2).min(col_min_x - 2);
                while used_stub_xs.iter().any(|&u| (u - x).abs() < 3) {
                    x -= 1;
                }
                used_stub_xs.push(x);
                x
            } else {
                let mut x = (full_dst_pts[0].0 + 2).max(col_max_x + 2);
                while used_stub_xs.iter().any(|&u| (u - x).abs() < 3) {
                    x += 1;
                }
                used_stub_xs.push(x);
                x
            };

            let mut full_hub_pts = Vec::with_capacity(full_dst_pts.len());
            for (bit, &dp) in full_dst_pts.iter().enumerate() {
                let hp = (x_hub, dp.1, dp.2);
                let hub_label = format!("wor_{}_{}_{bit}", prepared[*ti].spec.name, port);
                router.on_solid(hp, DUST)?;
                router.tile.build.labels.insert(hp, hub_label.clone());
                router.path(&hub_label, &[hp, dp], false, true)?;
                full_hub_pts.push(hp);
            }

            // Order drivers: `DirectChannel` first (straight); among `WireOr` drivers:
            // - If 3 `WireOr` drivers are stacked in Z (same X column, e.g. `urom0/1/2` in grid),
            //   put the MIDDLE-Z driver on `HubStraight` (`x_hub ± 3`, inner!), the SOUTHMOST on
            //   `HubSouth`, and the NORTHMOST on `HubNorth` so `[inner] ⊂ [outer]` nests with 0 crossings!
            // - Otherwise put the driver closest in X to `x_hub` on `HubStraight` and the other two on
            //   `HubSouth` / `HubNorth` sorted by `z_out`.
            let mut ordered = group_buses.clone();
            let all_wor = ordered
                .iter()
                .all(|&idx| buses[idx].mode == BusRouteMode::WireOr);
            if ordered.len() == 3 && all_wor {
                let xs: Vec<i32> = ordered.iter().map(|&i| src_taps[&i].0[0].0).collect();
                let x_span = xs.iter().max().unwrap() - xs.iter().min().unwrap();
                if x_span <= 12 {
                    ordered.sort_by_key(|&i| src_taps[&i].0[0].2);
                    // ordered = [northmost, middle, southmost] -> [HubStraight, HubSouth, HubNorth]
                    ordered = vec![ordered[1], ordered[2], ordered[0]];
                } else {
                    ordered.sort_by_key(|&idx| (src_taps[&idx].0[0].0 - x_hub).abs());
                    let has_south_sibling = |b_idx: usize| -> bool {
                        let fi = name_to_idx[&buses[b_idx].from_inst];
                        let my_col = plan.cols[fi];
                        let my_z = src_taps[&b_idx].0[0].2;
                        chan_indices.iter().any(|&obi| {
                            obi != b_idx
                                && plan.cols[name_to_idx[&buses[obi].from_inst]] == my_col
                                && src_taps[&obi].0[0].2 > my_z
                        }) || local_east_wires
                            .iter()
                            .any(|&(lcol, lz)| lcol == plan.col_x_span[fi] && lz > my_z)
                    };
                    // `ordered` maps to `[HubStraight, HubSouth, HubNorth]`:
                    // Put a driver with NO south sibling on `ordered[1]` (`HubSouth`) so any
                    // driver with a south sibling gets `HubStraight` or `HubNorth` (0 twist!).
                    if has_south_sibling(ordered[1]) {
                        if !has_south_sibling(ordered[2]) {
                            ordered.swap(1, 2);
                        } else if !has_south_sibling(ordered[0]) {
                            ordered.swap(0, 1);
                        }
                    } else if !has_south_sibling(ordered[2]) {
                        let z1 = src_taps[&ordered[1]].0[0].2;
                        let z2 = src_taps[&ordered[2]].0[0].2;
                        if z1 < z2 {
                            ordered.swap(1, 2);
                        }
                    }
                }
            } else {
                ordered.sort_by_key(|&idx| {
                    let is_wor = usize::from(buses[idx].mode == BusRouteMode::WireOr);
                    let sx = src_taps[&idx].0[0].0;
                    (is_wor, (sx - x_hub).abs())
                });
                if ordered.len() == 3 {
                    let has_south_sibling = |b_idx: usize| -> bool {
                        let fi = name_to_idx[&buses[b_idx].from_inst];
                        let my_z = src_taps[&b_idx].0[0].2;
                        chan_indices.iter().any(|&obi| {
                            obi != b_idx
                                && name_to_idx[&buses[obi].from_inst] == fi
                                && src_taps[&obi].0[0].2 > my_z
                        })
                    };
                    let s1 = has_south_sibling(ordered[1]);
                    let s2 = has_south_sibling(ordered[2]);
                    let z1 = src_taps[&ordered[1]].0[0].2;
                    let z2 = src_taps[&ordered[2]].0[0].2;
                    if (s1 && !s2) || (s1 == s2 && z1 < z2) {
                        ordered.swap(1, 2);
                    }
                }
            }

            let approaches = [
                HubApproach::HubStraight,
                HubApproach::HubSouth,
                HubApproach::HubNorth,
            ];
            for (slot, &b_idx) in ordered.iter().enumerate() {
                let app = approaches[slot % approaches.len()];
                let fixed_x = match app {
                    HubApproach::HubStraight => None,
                    HubApproach::HubSouth | HubApproach::HubNorth => Some(x_hub),
                    HubApproach::Direct => unreachable!(),
                };
                let dst_pts = slice_dst(&router.tile, b_idx, &full_dst_pts);
                let hub_pts = slice_dst(&router.tile, b_idx, &full_hub_pts);
                dst_entries.insert(
                    b_idx,
                    (
                        dst_pts,
                        hub_pts,
                        app,
                        fixed_x,
                        info.entry_dir,
                        info.multi_reader_floor,
                    ),
                );
            }
        } else {
            // Unlimited N-way Wire-OR landing spine (`N >= 4` drivers):
            // Build ONE horizontal dust+repeater spine extending outward from `dp` along `approach_step_x`
            // with `num_hubs = ceil((N - 1) / 2)` spaced tap hubs (`ΔX >= 4`), assigning northern sources
            // to `HubNorth`, southern sources to `HubSouth`, and optional middle source to `HubStraight`!
            let n_drv = group_buses.len();
            let num_hubs = n_drv.div_ceil(2);
            let approach_step_x = if info.entry_dir == Dir::West { 1 } else { -1 };
            let mut hub_xs = Vec::with_capacity(num_hubs);
            let mut cur_x = if approach_step_x < 0 {
                (full_dst_pts[0].0 - 3).min(col_min_x - 3)
            } else {
                (full_dst_pts[0].0 + 3).max(col_max_x + 3)
            };
            for _ in 0..num_hubs {
                while used_stub_xs.iter().any(|&u| (u - cur_x).abs() < 4) {
                    cur_x += approach_step_x;
                }
                hub_xs.push(cur_x);
                cur_x += approach_step_x * 4;
            }
            let x_outer = *hub_xs.last().unwrap() + approach_step_x;
            for (bit, &dp) in full_dst_pts.iter().enumerate() {
                let outer = (x_outer, dp.1, dp.2);
                let hub_label = format!("wor_{}_{}_{bit}", prepared[*ti].spec.name, port);
                router.on_solid(outer, DUST)?;
                router.tile.build.labels.insert(outer, hub_label.clone());
                router.path(&hub_label, &[outer, dp], false, true)?;
            }
            // Verify each `hub_xs[k]` sits on DUST (not an auto-inserted spine repeater); nudge if needed.
            let y0 = full_dst_pts[0].1;
            let z0 = full_dst_pts[0].2;
            for hx in &mut hub_xs {
                if router
                    .tile
                    .build
                    .cells
                    .get(&(*hx, y0, z0))
                    .is_some_and(|s| s.starts_with("minecraft:repeater"))
                {
                    *hx += approach_step_x;
                }
                used_stub_xs.push(*hx);
            }

            // Split drivers into northern (`HubNorth`) and southern (`HubSouth`) halves by `z_out`,
            // then within EACH half assign `hub_xs` in exact concentric X-nesting order so NO two
            // drivers on the same side of the Wire-OR spine ever interleave!
            let mut ordered = group_buses.clone();
            ordered.sort_by_key(|&idx| src_taps[&idx].0[0].2);

            let n_north = n_drv / 2;
            let mut north_drvs = ordered[..n_north].to_vec();
            let mut south_drvs = ordered[n_north..].to_vec();

            // Sort `hub_xs` ascending (`x_small < ... < x_large`) for deterministic concentric pairing:
            // - West-side drivers (`x_out < hx`): descending `x_out` -> `[x_near, hx_small] ⊂ [x_far, hx_large]`!
            // - East-side drivers (`x_out > hx`): descending `x_out` -> `[hx_large, x_near] ⊂ [hx_small, x_far]`!
            // Putting West-side drivers on the leftmost `hub_xs` and East-side drivers on the rightmost
            // `hub_xs` (each sorted descending by `x_out`) guarantees 0 crossings AND 100% nesting!
            let mut sorted_hub_xs = hub_xs.clone();
            sorted_hub_xs.sort_unstable();
            let hub_mid_x = sorted_hub_xs[sorted_hub_xs.len() / 2];

            let assign_side = |drvs: &mut Vec<usize>,
                               app: HubApproach,
                               dst_entries: &mut BTreeMap<
                usize,
                (Vec<Point>, Vec<Point>, HubApproach, Option<i32>, Dir, bool),
            >| {
                let mut west_d: Vec<usize> = drvs
                    .iter()
                    .copied()
                    .filter(|&i| src_taps[&i].0[0].0 < hub_mid_x)
                    .collect();
                let mut east_d: Vec<usize> = drvs
                    .iter()
                    .copied()
                    .filter(|&i| src_taps[&i].0[0].0 >= hub_mid_x)
                    .collect();
                west_d.sort_by(|&a, &b| src_taps[&b].0[0].0.cmp(&src_taps[&a].0[0].0));
                east_d.sort_by(|&a, &b| src_taps[&b].0[0].0.cmp(&src_taps[&a].0[0].0));
                let mut paired = Vec::with_capacity(drvs.len());
                paired.extend(west_d);
                paired.extend(east_d);
                for (k, &b_idx) in paired.iter().enumerate() {
                    let hx = sorted_hub_xs[k];
                    let full_hub_pts: Vec<Point> =
                        full_dst_pts.iter().map(|&dp| (hx, dp.1, dp.2)).collect();
                    let dst_pts = slice_dst(&router.tile, b_idx, &full_dst_pts);
                    let hub_pts = slice_dst(&router.tile, b_idx, &full_hub_pts);
                    dst_entries.insert(
                        b_idx,
                        (
                            dst_pts,
                            hub_pts,
                            app,
                            Some(hx),
                            info.entry_dir,
                            info.multi_reader_floor,
                        ),
                    );
                }
            };
            assign_side(&mut north_drvs, HubApproach::HubNorth, &mut dst_entries);
            assign_side(&mut south_drvs, HubApproach::HubSouth, &mut dst_entries);
            if north_drvs.len() > 1 {
                wire_or_hub_pools.push((
                    north_drvs,
                    sorted_hub_xs[..n_north].to_vec(),
                ));
            }
            if south_drvs.len() > 1 {
                wire_or_hub_pools.push((
                    south_drvs,
                    sorted_hub_xs[..(n_drv - n_north)].to_vec(),
                ));
            }
        }
    }

    // -------------------------------------------------------------------------
    // Phase 4a: Build `BusPlan` list, assign channels, then allocate pin-ordered stub X columns!
    // -------------------------------------------------------------------------
    let mut bus_plans: Vec<BusPlan> = Vec::with_capacity(chan_indices.len());
    let mut fixed_out_xs: Vec<Option<i32>> = Vec::with_capacity(chan_indices.len());
    let mut fixed_in_xs: Vec<Option<i32>> = Vec::with_capacity(chan_indices.len());
    let mut out_dirs: Vec<Dir> = Vec::with_capacity(chan_indices.len());

    for &b_idx in &chan_indices {
        let bus = &buses[b_idx];
        let fi = name_to_idx[&bus.from_inst];
        let ti = name_to_idx[&bus.to_inst];
        let (start_pts, opt_x_out, out_dir, from_fanout_trunk) = src_taps[&b_idx].clone();
        let (dst_pts, hub_pts, approach, opt_x_in, dst_entry_dir, multi_reader_floor) =
            dst_entries[&b_idx].clone();
        let width = start_pts.len();
        let y_base = start_pts[0].1;
        let dy = dst_pts[0].1 - start_pts[0].1;
        let z_out = start_pts[0].2;
        let z_in = if hub_pts.is_empty() {
            dst_pts[0].2
        } else {
            hub_pts[0].2
        };

        // Provisional X coordinates for initial interval-coloring channel assignment.
        let approx_x_out = opt_x_out.unwrap_or_else(|| match out_dir {
            Dir::West => plan.col_x_span[fi].0 - 3,
            _ => plan.col_x_span[fi].1 + 3,
        });
        let approx_x_in = opt_x_in.unwrap_or_else(|| match dst_entry_dir {
            Dir::West => plan.col_x_span[ti].1 + 3,
            _ => plan.col_x_span[ti].0 - 3,
        });

        fixed_out_xs.push(opt_x_out);
        fixed_in_xs.push(opt_x_in);
        out_dirs.push(out_dir);

        bus_plans.push(BusPlan {
            bus_idx: b_idx,
            from_idx: fi,
            to_idx: ti,
            width,
            y_base,
            dy,
            start_pts,
            dst_pts,
            approach,
            hub_pts,
            x_out: approx_x_out,
            x_in: approx_x_in,
            z_out,
            z_in,
            channel: ChannelSide::South,
            track: 0,
            z_lane: 0,
            from_fanout_trunk,
            multi_reader_floor,
            dst_entry_dir,
            bypass_x: None,
            metal_tier: 0,
            m2_y_elev: 0,
            m2_via: None,
            or_trunk_tap: None,
        });
    }

    // Assign channels respecting TwoRowUFold rows, WireOr sides, local corridor wires, interval 2-coloring,
    // and untwisting multi-pin corridors so northern/southern pins never cross in front of a macro!
    assign_channels(
        plan,
        buses,
        &mut bus_plans,
        &out_dirs,
        &local_west_wires,
        &local_east_wires,
    );

    // Allocate final pin-ordered `x_out` and `x_in` stub columns and solve Left-Edge tracks +
    // automatic 3D `AutoCross` bridges. If any channel hits an unresolvable VCG 2-cycle, flip
    // a non-forced conflicting bus to the opposite channel (`North <-> South`) and re-pack!
    let stub_goes_south = |channel: ChannelSide, m_idx: usize| -> bool {
        match channel {
            ChannelSide::South => true,
            ChannelSide::North => false,
            ChannelSide::Mid => plan.rows[m_idx] == 0,
        }
    };

    let base_used_stub_xs = used_stub_xs.clone();
    let board_min_x = plan.aabbs.iter().map(|a| a.0 .0).min().unwrap_or(0);
    let mut flip_counts: Vec<usize> = vec![0; bus_plans.len()];
    let mut channels_used = 0usize;
    let mut crossings: Vec<PlannedCrossing> = Vec::new();

    for _attempt in 0..64 {
        used_stub_xs = base_used_stub_xs.clone();
        for (idx, bp) in bus_plans.iter_mut().enumerate() {
            bp.bypass_x = None;
            bp.m2_via = None;
            bp.m2_y_elev = 0;
            bp.or_trunk_tap = None;
            bp.track = 0;
            bp.z_lane = 0;
            if let Some(x) = fixed_out_xs[idx] {
                bp.x_out = x;
            }
            if let Some(x) = fixed_in_xs[idx] {
                bp.x_in = x;
            }
        }

        // 1) Pin-ordered `x_out` allocation grouped by `(col_x_span, out_dir)` using per-macro
        //    directional obstacle clearance (never detouring past non-overlapping wide column siblings!).
        let mut out_corridors: BTreeMap<((i32, i32), i32), Vec<usize>> = BTreeMap::new();
        for (idx, bp) in bus_plans.iter().enumerate() {
            if fixed_out_xs[idx].is_some() {
                continue;
            }
            let dir_key = if out_dirs[idx] == Dir::West { -1 } else { 1 };
            out_corridors
                .entry((plan.col_x_span[bp.from_idx], dir_key))
                .or_default()
                .push(idx);
        }
        for ((_span, dir_key), mut idxs) in out_corridors {
            let mut south_b: Vec<usize> = idxs
                .iter()
                .copied()
                .filter(|&i| stub_goes_south(bus_plans[i].channel, bus_plans[i].from_idx))
                .collect();
            let mut north_b: Vec<usize> = idxs
                .iter()
                .copied()
                .filter(|&i| !stub_goes_south(bus_plans[i].channel, bus_plans[i].from_idx))
                .collect();
            south_b.sort_by(|&a, &b| bus_plans[b].z_out.cmp(&bus_plans[a].z_out));
            north_b.sort_by(|&a, &b| bus_plans[a].z_out.cmp(&bus_plans[b].z_out));
            idxs.clear();
            idxs.extend(south_b);
            idxs.extend(north_b);
            for i in idxs {
                let sg = if bus_plans[i].metal_tier > 0 { 4 } else { 3 };
                let goes_south = stub_goes_south(bus_plans[i].channel, bus_plans[i].from_idx);
                let x_pin = bus_plans[i].start_pts[0].0;
                let z_pin = bus_plans[i].z_out;
                let y_lo = bus_plans[i].start_pts[0].1;
                let y_hi = y_lo + 2 * (bus_plans[i].width.saturating_sub(1) as i32);
                let bound = directional_face_bound(
                    plan,
                    bus_plans[i].from_idx,
                    x_pin,
                    z_pin,
                    dir_key,
                    goes_south,
                );
                let base_x = if dir_key < 0 { bound - 3 } else { bound + 3 };
                bus_plans[i].x_out = alloc_x_directional(
                    base_x,
                    dir_key,
                    sg,
                    plan,
                    &router.tile,
                    bus_plans[i].from_idx,
                    x_pin,
                    z_pin,
                    y_lo,
                    y_hi,
                    goes_south,
                    board_min_z,
                    board_max_z,
                    &mut used_stub_xs,
                );
            }
        }

        // 2) Pin-ordered `x_in` allocation grouped by `(col_x_span, dst_entry_dir)`.
        let mut in_corridors: BTreeMap<((i32, i32), i32), Vec<usize>> = BTreeMap::new();
        for (idx, bp) in bus_plans.iter().enumerate() {
            if fixed_in_xs[idx].is_some() {
                continue;
            }
            let dir_key = if bp.dst_entry_dir == Dir::West { 1 } else { -1 };
            in_corridors
                .entry((plan.col_x_span[bp.to_idx], dir_key))
                .or_default()
                .push(idx);
        }
        // Count West-facing `y >= 0` VerticalControl input pins per column `col_x_span` so
        // multi-bit `x_in` stubs leave a clear vertical alley in front of those control pins!
        let mut col_vctl_west_in: HashMap<(i32, i32), i32> = HashMap::new();
        for bus in buses {
            if bus.mode != BusRouteMode::VerticalControl {
                continue;
            }
            if let Some(&ti) = name_to_idx.get(&bus.to_inst) {
                let to_origin = plan.origins[ti];
                if let Some(pts) = prepared[ti].tile.inputs.get(&bus.to_port) {
                    let resolved: Vec<Point> = pts
                        .iter()
                        .map(|&p| (p.0 + to_origin.0, p.1 + to_origin.1, p.2 + to_origin.2))
                        .collect();
                    if !resolved.is_empty() && resolved[0].1 >= 0 {
                        let dinfo = infer_input_info(&router.tile, &resolved);
                        if dinfo.entry_dir == Dir::East {
                            *col_vctl_west_in.entry(plan.col_x_span[ti]).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        for ((span, dir_key), mut idxs) in in_corridors {
            let mut south_b: Vec<usize> = idxs
                .iter()
                .copied()
                .filter(|&i| stub_goes_south(bus_plans[i].channel, bus_plans[i].to_idx))
                .collect();
            let mut north_b: Vec<usize> = idxs
                .iter()
                .copied()
                .filter(|&i| !stub_goes_south(bus_plans[i].channel, bus_plans[i].to_idx))
                .collect();
            south_b.sort_by(|&a, &b| bus_plans[b].z_in.cmp(&bus_plans[a].z_in));
            north_b.sort_by(|&a, &b| bus_plans[a].z_in.cmp(&bus_plans[b].z_in));
            idxs.clear();
            idxs.extend(south_b);
            idxs.extend(north_b);
            let vctl_pad = if dir_key < 0 {
                let vc = col_vctl_west_in.get(&span).copied().unwrap_or(0);
                if vc > 0 { 2 * vc + 5 } else { 0 }
            } else {
                0
            };
            let mut col_has_tall_bus = false;
            if plan.kind.is_compact_grid() && dir_key < 0 {
                let my_z_max = plan.aabbs[bus_plans[idxs[0]].to_idx].1 .2;
                let my_z_min = plan.aabbs[bus_plans[idxs[0]].to_idx].0 .2;
                for &i in &idxs {
                    let lo = bus_plans[i].x_out.min(span.0) - 4;
                    let hi = bus_plans[i].x_out.max(span.0) + 4;
                    let span_z = if stub_goes_south(bus_plans[i].channel, bus_plans[i].to_idx) {
                        plan.aabbs
                            .iter()
                            .filter(|a| a.1 .0 >= lo && a.0 .0 <= hi)
                            .map(|a| a.1 .2)
                            .max()
                            .unwrap_or(my_z_max)
                            - my_z_max
                    } else {
                        my_z_min
                            - plan
                                .aabbs
                                .iter()
                                .filter(|a| a.1 .0 >= lo && a.0 .0 <= hi)
                                .map(|a| a.0 .2)
                                .min()
                                .unwrap_or(my_z_min)
                    };
                    if span_z > 40 {
                        col_has_tall_bus = true;
                    }
                }
            }
            // Seed `prev_in_x` separately for South vs North groups so a South stub never pushes
            // an unrelated North stub far outward!
            let init_prev_south: Option<i32> = if dir_key < 0 {
                bus_plans
                    .iter()
                    .enumerate()
                    .filter(|&(j, bp)| {
                        fixed_in_xs[j].is_some()
                            && plan.col_x_span[bp.to_idx] == span
                            && bp.dst_entry_dir != Dir::West
                            && stub_goes_south(bp.channel, bp.to_idx)
                    })
                    .map(|(_, bp)| bp.x_in)
                    .min()
            } else {
                None
            };
            let init_prev_north: Option<i32> = if dir_key < 0 {
                bus_plans
                    .iter()
                    .enumerate()
                    .filter(|&(j, bp)| {
                        fixed_in_xs[j].is_some()
                            && plan.col_x_span[bp.to_idx] == span
                            && bp.dst_entry_dir != Dir::West
                            && !stub_goes_south(bp.channel, bp.to_idx)
                    })
                    .map(|(_, bp)| bp.x_in)
                    .min()
            } else {
                None
            };
            let mut prev_in_x: Option<i32> = init_prev_south;
            let mut prev_dir_south: Option<bool> = None;
            for i in idxs {
                let goes_south = stub_goes_south(bus_plans[i].channel, bus_plans[i].to_idx);
                if prev_dir_south != Some(goes_south) {
                    prev_in_x = if goes_south {
                        init_prev_south
                    } else {
                        init_prev_north
                    };
                    prev_dir_south = Some(goes_south);
                }
                let x_pin = if !bus_plans[i].hub_pts.is_empty() {
                    bus_plans[i].hub_pts[0].0
                } else {
                    bus_plans[i].dst_pts[0].0
                };
                let z_pin = bus_plans[i].z_in;
                let y_lo = bus_plans[i].dst_pts[0].1;
                let y_hi = y_lo + 2 * (bus_plans[i].width.saturating_sub(1) as i32);
                let bound = directional_face_bound(
                    plan,
                    bus_plans[i].to_idx,
                    x_pin,
                    z_pin,
                    dir_key,
                    goes_south,
                );
                let mut base = if dir_key > 0 {
                    if !bus_plans[i].hub_pts.is_empty() {
                        bus_plans[i].hub_pts[0].0 + 3
                    } else {
                        bound + 3
                    }
                } else if !bus_plans[i].hub_pts.is_empty() {
                    bus_plans[i].hub_pts[0].0 - 3 - vctl_pad
                } else {
                    bound - 3 - vctl_pad
                };
                // On `CompactMultiBankGrid`, if a West-entering bus spans a much taller upstream
                // column (e.g., `pc_ctl` spanning tall ROMs into a shorter datapath column), leave
                // exact `even_odd_bus_cross` clearance from sibling shorter-Z stubs on the same
                // column face so shorter-Z tracks tuck strictly INSIDE the tall column's Z shadow!
                let sg = if bus_plans[i].metal_tier > 0 { 4 } else { 3 };
                // Enforce monotonic pin-ordered nesting: a later (more inner-Z) stub in the same
                // directional group must never be placed inside an earlier stub's horizontal lead!
                if dir_key < 0 {
                    if let Some(px) = prev_in_x {
                        base = base.min(px - sg);
                    }
                } else if let Some(px) = prev_in_x {
                    base = base.max(px + sg);
                }
                if col_has_tall_bus && dir_key < 0 {
                    let lo = bus_plans[i].x_out.min(span.0) - 4;
                    let hi = bus_plans[i].x_out.max(span.0) + 4;
                    let tall_z = if goes_south {
                        plan.aabbs
                            .iter()
                            .filter(|a| a.1 .0 >= lo && a.0 .0 <= hi)
                            .map(|a| a.1 .2)
                            .max()
                            .unwrap_or(0)
                            - plan.aabbs[bus_plans[i].to_idx].1 .2
                    } else {
                        plan.aabbs[bus_plans[i].to_idx].0 .2
                            - plan
                                .aabbs
                                .iter()
                                .filter(|a| a.1 .0 >= lo && a.0 .0 <= hi)
                                .map(|a| a.0 .2)
                                .min()
                                .unwrap_or(0)
                    };
                    let cand_ok = |cand: i32| -> bool {
                        let crosses_base = base_used_stub_xs
                            .iter()
                            .any(|&u| u >= cand - 2 && u <= x_pin + 2);
                        let crowds_out = bus_plans.iter().enumerate().any(|(j, obp)| {
                            j != i
                                && stub_goes_south(obp.channel, obp.from_idx) == goes_south
                                && ((obp.x_out >= cand - 2 && obp.x_out <= x_pin + 2)
                                    || (obp.x_out - cand).abs() < 15)
                        });
                        !crosses_base
                            && !crowds_out
                            && directional_stub_clear(
                                plan,
                                &router.tile,
                                bus_plans[i].to_idx,
                                cand,
                                x_pin,
                                z_pin,
                                y_lo,
                                y_hi,
                                goes_south,
                                board_min_z,
                                board_max_z,
                            )
                    };
                    if tall_z > 100 {
                        if let Some(px) = prev_in_x {
                            let cand27 = base.min(px - 27);
                            let cand15 = base.min(px - 15);
                            if cand_ok(cand27) {
                                base = cand27;
                            } else if cand_ok(cand15) {
                                base = cand15;
                            }
                        }
                    } else if tall_z > 40 {
                        if let Some(px) = prev_in_x {
                            let cand15 = base.min(px - 15);
                            if cand_ok(cand15) {
                                base = cand15;
                            }
                        }
                    }
                }
                bus_plans[i].x_in = alloc_x_directional(
                    base,
                    dir_key,
                    sg,
                    plan,
                    &router.tile,
                    bus_plans[i].to_idx,
                    x_pin,
                    z_pin,
                    y_lo,
                    y_hi,
                    goes_south,
                    board_min_z,
                    board_max_z,
                    &mut used_stub_xs,
                );
                prev_in_x = Some(bus_plans[i].x_in);
            }
        }

        // 3) Re-order multi-fanout trunk `tap_xs` now that final `channel` and `x_in` are known!
        for (pool_buses, pool_xs_orig) in &fanout_trunk_pools {
            let mut pool_xs = pool_xs_orig.clone();
            pool_xs.sort_unstable();
            let mid_x = pool_xs[pool_xs.len() / 2];
            let mut bp_idxs: Vec<usize> = pool_buses
                .iter()
                .filter_map(|&bi| bus_plans.iter().position(|bp| bp.bus_idx == bi))
                .collect();
            if bp_idxs.len() != pool_xs.len() {
                continue;
            }
            bp_idxs.sort_by(|&a, &b| {
                let ca = bus_plans[a].channel;
                let cb = bus_plans[b].channel;
                // In TwoRowUFold, place cross-row `Mid` taps strictly WEST of `North`/`South`
                // taps on the same trunk so any West-perimeter `bypass_x` stub clears all
                // eastbound `North`/`South` tracks with zero collisions!
                let key = |c: ChannelSide| -> u8 {
                    if plan.mid_z_band.is_some() {
                        match c {
                            ChannelSide::Mid => 0,
                            ChannelSide::North => 1,
                            ChannelSide::South => 2,
                        }
                    } else {
                        match c {
                            ChannelSide::North => 0,
                            ChannelSide::South => 1,
                            ChannelSide::Mid => 2,
                        }
                    }
                };
                let xa = bus_plans[a].x_in;
                let xb = bus_plans[b].x_in;
                let ea = usize::from(xa >= mid_x);
                let eb = usize::from(xb >= mid_x);
                key(ca)
                    .cmp(&key(cb))
                    .then_with(|| ea.cmp(&eb))
                    .then_with(|| xb.cmp(&xa))
            });
            for (k, &bp_i) in bp_idxs.iter().enumerate() {
                let tx = pool_xs[k];
                bus_plans[bp_i].x_out = tx;
                for p in &mut bus_plans[bp_i].start_pts {
                    p.0 = tx;
                }
            }
        }

        // 4) Re-order `N >= 4` Wire-OR spine `hub_xs` using ACTUAL final `bp.x_out` so drivers
        //    stacked in the same X column (e.g. `wb_inp` vs `wb_clz`) nest 100% concentrically!
        for (pool_buses, pool_xs_orig) in &wire_or_hub_pools {
            let mut pool_xs = pool_xs_orig.clone();
            pool_xs.sort_unstable();
            let mid_x = pool_xs[pool_xs.len() / 2];
            let mut bp_idxs: Vec<usize> = pool_buses
                .iter()
                .filter_map(|&bi| bus_plans.iter().position(|bp| bp.bus_idx == bi))
                .collect();
            if bp_idxs.len() != pool_xs.len() {
                continue;
            }
            bp_idxs.sort_by(|&a, &b| {
                let xa = bus_plans[a].x_out;
                let xb = bus_plans[b].x_out;
                let ea = usize::from(xa >= mid_x);
                let eb = usize::from(xb >= mid_x);
                ea.cmp(&eb).then_with(|| xb.cmp(&xa))
            });
            for (k, &bp_i) in bp_idxs.iter().enumerate() {
                let hx = pool_xs[k];
                bus_plans[bp_i].x_in = hx;
                for p in &mut bus_plans[bp_i].hub_pts {
                    p.0 = hx;
                }
            }
        }

        // Phase 4b: Left-Edge Interval-Graph Track Packing & Automatic 3D `AutoCross` Resolution.
        let (ch_used, xings, unresolved) = allocate_tracks_and_crossings(
            plan,
            buses,
            &mut bus_plans,
            board_min_x,
            board_min_z,
            board_max_z,
            &mut used_stub_xs,
        );
        channels_used = ch_used;
        crossings = xings;

        let Some((a_bus, b_bus)) = unresolved else {
            break;
        };

        // Try flipping a non-forced conflicting bus to the opposite channel (`North <-> South`,
        // or moving a same-row `Mid` bus out to `North`/`South`), NEVER twisting any multi-pin
        // face corridor or crossing a sibling fanout trunk!
        let would_twist = |i: usize, new_ch: ChannelSide| -> bool {
            if plan.mid_z_band.is_some() {
                return false;
            }
            let bp = &bus_plans[i];
            let in_dir = if bp.dst_entry_dir == Dir::West { 1 } else { -1 };
            let out_dir = if out_dirs[i] == Dir::West { -1 } else { 1 };
            let my_in_col = plan.col_x_span[bp.to_idx];
            let my_out_col = plan.col_x_span[bp.from_idx];
            // Never flip a channel stub across a locally-routed horizontal wire on the same column face!
            if in_dir < 0 {
                for &(lcol, lz) in &local_west_wires {
                    if lcol == my_in_col && bp.z_in != lz
                        && ((bp.z_in > lz && new_ch == ChannelSide::North)
                            || (bp.z_in < lz && new_ch == ChannelSide::South))
                        {
                            return true;
                        }
                }
            }
            if out_dir > 0 {
                for &(lcol, lz) in &local_east_wires {
                    if lcol == my_out_col && bp.z_out != lz
                        && ((bp.z_out > lz && new_ch == ChannelSide::North)
                            || (bp.z_out < lz && new_ch == ChannelSide::South))
                        {
                            return true;
                        }
                }
            }
            for (j, other) in bus_plans.iter().enumerate() {
                if j == i {
                    continue;
                }
                // Check input corridor twist.
                let o_in_dir = if other.dst_entry_dir == Dir::West { 1 } else { -1 };
                if plan.col_x_span[other.to_idx] == my_in_col
                    && o_in_dir == in_dir
                    && other.z_in != bp.z_in
                    && ((bp.z_in < other.z_in
                        && new_ch == ChannelSide::South
                        && other.channel == ChannelSide::North)
                        || (bp.z_in > other.z_in
                            && new_ch == ChannelSide::North
                            && other.channel == ChannelSide::South))
                    {
                        return true;
                    }
                // Check output corridor twist (including sibling fanout trunks!).
                let o_out_dir = if out_dirs[j] == Dir::West { -1 } else { 1 };
                if plan.col_x_span[other.from_idx] == my_out_col
                    && o_out_dir == out_dir
                    && other.z_out != bp.z_out
                {
                    // Single-fanout output sitting inside a sibling fanout trunk MUST NOT cross it!
                    if !bp.from_fanout_trunk && other.from_fanout_trunk
                        && ((bp.z_out < other.z_out && new_ch == ChannelSide::South)
                            || (bp.z_out > other.z_out && new_ch == ChannelSide::North))
                        {
                            return true;
                        }
                    if !bp.from_fanout_trunk && !other.from_fanout_trunk
                        && ((bp.z_out < other.z_out
                            && new_ch == ChannelSide::South
                            && other.channel == ChannelSide::North)
                            || (bp.z_out > other.z_out
                                && new_ch == ChannelSide::North
                                && other.channel == ChannelSide::South))
                        {
                            return true;
                        }
                }
            }
            false
        };

        let can_flip = |i: usize| -> Option<ChannelSide> {
            let bp = &bus_plans[i];
            if plan.cavity_forced_side.contains_key(&bp.from_idx)
                || plan.cavity_forced_side.contains_key(&bp.to_idx)
            {
                return None;
            }
            let has_mid = plan.mid_z_band.is_some();
            if has_mid {
                let r_from = plan.rows[bp.from_idx];
                let r_to = plan.rows[bp.to_idx];
                if r_from == r_to {
                    return match bp.channel {
                        ChannelSide::Mid => Some(if r_from == 0 {
                            ChannelSide::North
                        } else {
                            ChannelSide::South
                        }),
                        ChannelSide::North if bp.approach != HubApproach::HubNorth => {
                            Some(ChannelSide::Mid)
                        }
                        ChannelSide::South if bp.approach != HubApproach::HubSouth => {
                            Some(ChannelSide::Mid)
                        }
                        _ => None,
                    };
                }
                None
            } else {
                let cand = match bp.channel {
                    ChannelSide::North if bp.approach != HubApproach::HubNorth => {
                        Some(ChannelSide::South)
                    }
                    ChannelSide::South if bp.approach != HubApproach::HubSouth => {
                        Some(ChannelSide::North)
                    }
                    _ => None,
                }?;
                if would_twist(i, cand) {
                    None
                } else {
                    Some(cand)
                }
            }
        };

        let mut cands = Vec::new();
        let max_flips = if plan.mid_z_band.is_some() { 2 } else { 1 };
        if flip_counts[a_bus] < max_flips {
            if let Some(new_ch) = can_flip(a_bus) {
                cands.push((flip_counts[a_bus], a_bus, new_ch));
            }
        }
        if flip_counts[b_bus] < max_flips {
            if let Some(new_ch) = can_flip(b_bus) {
                cands.push((flip_counts[b_bus], b_bus, new_ch));
            }
        }
        cands.sort_by_key(|&(cnt, idx, _)| (cnt, idx));
        if let Some((_, pick, new_ch)) = cands.first().copied() {
            bus_plans[pick].channel = new_ch;
            flip_counts[pick] += 1;
            continue;
        }
        // Channel flipping exhausted or both buses forced: promote the narrower/shorter
        // M1 conflicting bus to Metal-2 (`metal_tier = 1`) — guaranteed 0-crossing 3D overpass!
        let m2_pick = [a_bus, b_bus]
            .into_iter()
            .filter(|&i| bus_plans[i].metal_tier == 0 && bus_plans[i].channel != ChannelSide::Mid)
            .min_by_key(|&i| {
                let span = (bus_plans[i].x_in - bus_plans[i].x_out).abs();
                (bus_plans[i].width, span, i)
            });
        if let Some(pick) = m2_pick {
            bus_plans[pick].metal_tier = 1;
            continue;
        }
        break;
    }

    // -------------------------------------------------------------------------
    // Phase 4c: Physically instantiate all `even_odd_bus_cross` bridges!
    // -------------------------------------------------------------------------
    if std::env::var_os("AUTOPLAN_DEBUG").is_some()
        && plan.kind == TopologyKind::Compact2DCavityGrid
    {
        for (&m_idx, &cside) in &plan.cavity_forced_side {
            eprintln!(
                "  [cavity] {} origin={:?} aabb={:?} side={:?}",
                prepared[m_idx].spec.name, plan.origins[m_idx], plan.aabbs[m_idx], cside
            );
        }
    }
    // Maps crossing index -> `(cross_in, cross_out, ortho_in, ortho_out)` in world coordinates.
    let pre_crossing_blocks_chan = router.tile.build.cells.len();
    let mut cross_eps: Vec<(Vec<Point>, Vec<Point>, Vec<Point>, Vec<Point>)> =
        Vec::with_capacity(crossings.len());
    for (ci, cr) in crossings.iter().enumerate() {
        let ep = place_oriented_bus_cross(
            &mut router,
            &format!("xc{ci}_o"),
            &format!("xc{ci}_c"),
            cr.cx,
            cr.y_base,
            cr.cz,
            cr.x_width,
            cr.z_width,
            cr.x_dir,
            cr.z_dir,
        )?;
        cross_eps.push(ep);
    }
    let crossing_blocks = pre_crossing_blocks
        + router.tile.build.cells.len().saturating_sub(pre_crossing_blocks_chan);

    // -------------------------------------------------------------------------
    // Phase 4d: Route every multi-bit channel bus via `BoardRouter::route_bus` / `or_into`!
    // -------------------------------------------------------------------------
    // Compute exact logical channel routed_bits from original declared channel buses
    // (Phase 5 adds `vctl` bits below).
    let mut routed_bits = 0usize;
    for bus in &buses[..orig_bus_count] {
        if bus.mode == BusRouteMode::VerticalControl {
            continue;
        }
        let fi = name_to_idx[&bus.from_inst];
        let ti = name_to_idx[&bus.to_inst];
        let src_len =
            router.tile.outputs[&format!("{}.{}", prepared[fi].spec.name, bus.from_port)].len();
        let dst_len =
            router.tile.inputs[&format!("{}.{}", prepared[ti].spec.name, bus.to_port)].len();
        if let Ok((_, dw)) = bus.resolve_ranges(src_len, dst_len) {
            routed_bits += dw;
        }
    }
    let _ = pre_routed_bits;
    // Route all host / standalone channel buses FIRST, then route same-channel `WireOr` trunk taps
    // (`bp.or_trunk_tap.is_some()`) so their host horizontal trunk dust cells already exist!
    for pass in [false, true] {
        for (bp_idx, bp) in bus_plans.iter().enumerate() {
            check_active_deadline("channel bus routing")?;
            if bp.or_trunk_tap.is_some() != pass {
                continue;
            }
            let bus = &buses[bp.bus_idx];
            route_channel_bus(&mut router, bus, bp_idx, bp, &bus_plans, &crossings, &cross_eps).map_err(|e| {
                err(format!(
                    "{} bus {} ({:?}, ch={:?}, x_out={}, x_in={}, z_out={}, z_in={}, z_lane={}): {e}",
                    plan.kind.name(),
                    bus.name,
                    bus.mode,
                    bp.channel,
                    bp.x_out,
                    bp.x_in,
                    bp.z_out,
                    bp.z_in,
                    bp.z_lane
                ))
            })?;
        }
    }

    let post_channel_blocks = router.tile.build.cells.len();
    let channel_blocks = post_channel_blocks
        .saturating_sub(macro_blocks)
        .saturating_sub(crossing_blocks);

    // -------------------------------------------------------------------------
    // Phase 5: Route all `VerticalControl` nets (1-to-1, multi-bit, 1-to-N fanout,
    //          shared source fanout spines, and voxel-aware 3D routing into interior pins!).
    // -------------------------------------------------------------------------
    if !vctl_indices.is_empty() {
        let ((cur_x0, cur_y0, cur_z0), (cur_x1, _, cur_z1)) = router.tile.build.bounds();
        let mut ctl_z_cursor = cur_z1 + 6;
        let mut ctl_x_cursor = cur_x0 - 8;
        let mut basement_y = cur_y0 - 4;
        // Dedicated open North/South tower yards for `y < 0` control nets (strictly below all `y >= 0`
        // M1/M2 channel buses, right outside the macro Z bounds `[board_min_z, board_max_z]`!).
        let mut neg_z_cursors = (board_min_z - 12, board_max_z + 12);
        let _ = (cur_x1, cur_z0);

        // Expand multi-bit / 1-to-1 VerticalControl buses into individual single-bit jobs,
        // while keeping `1 -> N (N in {16, 24, 32})` on `top_bottom_control_fanout`.
        struct SingleVctl {
            name: String,
            src: Point,
            dst: Point,
            src_aabb: (Point, Point),
            from_shared_trunk: bool,
        }
        let mut single_jobs: Vec<SingleVctl> = Vec::new();

        for &b_idx in &vctl_indices {
            let bus = &buses[b_idx];
            let fi = name_to_idx[&bus.from_inst];
            let ti = name_to_idx[&bus.to_inst];
            let src_q = format!("{}.{}", prepared[fi].spec.name, bus.from_port);
            let dst_q = format!("{}.{}", prepared[ti].spec.name, bus.to_port);
            let raw_src = router.tile.outputs[&src_q].clone();
            let raw_dst = router.tile.inputs[&dst_q].clone();
            let (sw, dw) = bus.resolve_ranges(raw_src.len(), raw_dst.len())?;

            let (src_pts, from_shared) = if let Some(tapped) = shared_vctl_taps.get(&b_idx) {
                (tapped.clone(), true)
            } else {
                (raw_src[bus.src_offset..bus.src_offset + sw].to_vec(), false)
            };
            let dst_pts = raw_dst[bus.dst_offset..bus.dst_offset + dw].to_vec();

            if src_pts.len() == 1 && dst_pts.len() > 1 && matches!(dst_pts.len(), 16 | 24 | 32) {
                route_vertical_control(
                    &mut router,
                    bus,
                    &src_pts,
                    &dst_pts,
                    plan.aabbs[fi],
                    plan.aabbs[ti],
                    &plan.aabbs,
                    &mut ctl_z_cursor,
                    &mut ctl_x_cursor,
                    &mut used_stub_xs,
                    &crossings,
                )?;
                routed_bits += dst_pts.len();
            } else if src_pts.len() == 1 && dst_pts.len() > 1 {
                for (bit, &dp) in dst_pts.iter().enumerate() {
                    single_jobs.push(SingleVctl {
                        name: format!("{}_{bit}", bus.name),
                        src: src_pts[0],
                        dst: dp,
                        src_aabb: plan.aabbs[fi],
                        from_shared_trunk: from_shared,
                    });
                    routed_bits += 1;
                }
            } else {
                for bit in 0..src_pts.len() {
                    let lbl = if src_pts.len() == 1 {
                        bus.name.clone()
                    } else {
                        format!("{}_{bit}", bus.name)
                    };
                    single_jobs.push(SingleVctl {
                        name: lbl,
                        src: src_pts[bit],
                        dst: dst_pts[bit],
                        src_aabb: plan.aabbs[fi],
                        from_shared_trunk: from_shared,
                    });
                    routed_bits += 1;
                }
            }
        }

        // Group single-bit jobs by exact `src` point: any source with >= 2 consumers gets a
        // clean perimeter fanout spine so multiple VerticalControl nets never collide on `src`!
        let mut by_src: BTreeMap<Point, Vec<usize>> = BTreeMap::new();
        for (ji, job) in single_jobs.iter().enumerate() {
            by_src.entry(job.src).or_default().push(ji);
        }

        let mut job_src_override: Vec<(Point, bool)> = single_jobs
            .iter()
            .map(|j| (j.src, j.from_shared_trunk))
            .collect();

        // Build per-job escape rays (`len = 10` outward from every unrouted input pin, `len = 6`
        // outward from every unrouted output pin) so no earlier VerticalControl wire or tower EVER
        // walls off an unrouted pin's departure/approach runway!
        let mut active_rays: Vec<(usize, PinRay)> = Vec::with_capacity(single_jobs.len() * 2);
        for (ji, job) in single_jobs.iter().enumerate() {
            let (eff_src, on_spine) = job_src_override[ji];
            if let Some((p1, _)) = find_vctl_departure(&router.tile, eff_src, on_spine, job.dst, job.dst) {
                active_rays.push((
                    ji,
                    PinRay {
                        pin: eff_src,
                        dx: (p1.0 - eff_src.0).signum(),
                        dz: (p1.2 - eff_src.2).signum(),
                        len: 4,
                    },
                ));
            }
            let dinfo = infer_input_info(&router.tile, &[job.dst]);
            let (ex, ez) = dinfo.entry_dir.delta();
            active_rays.push((
                ji,
                PinRay {
                    pin: job.dst,
                    dx: -ex,
                    dz: -ez,
                    len: 6,
                },
            ));
        }

        let board_min_macro_y = plan.aabbs.iter().map(|a| a.0 .1).min().unwrap_or(0);
        let mut vfan_groups: Vec<Vec<usize>> = Vec::new();
        let mut vfan_feed_gt: Vec<u32> = vec![0; single_jobs.len()];

        if single_jobs.len() <= 4 {
            let mut spine_x_cursor = router.tile.build.bounds().0 .0 + 4;
            let base_spine_z = ctl_z_cursor + 12;
            let mut spine_feed_rays: Vec<PinRay> = Vec::new();
            for (src_pt, idxs) in &by_src {
                if idxs.len() < 2 {
                    continue;
                }
                let k = idxs.len();
                let z_sp = base_spine_z;
                let y_sp = src_pt.1;
                let spine_len = (k as i32) * 6 + 2;
                let mut sx0 = spine_x_cursor.max(src_pt.0 - 4);
                while (0..=spine_len).any(|dx| {
                    router.tile.build.cells.contains_key(&(sx0 + dx, y_sp, z_sp))
                        || router.tile.build.cells.contains_key(&(sx0 + dx, y_sp - 1, z_sp))
                }) {
                    sx0 += 4;
                }
                spine_x_cursor = sx0 + spine_len + 16;

                let spine_name = format!("vfan_{}", single_jobs[idxs[0]].name);
                let spine_end = (sx0 + spine_len, y_sp, z_sp);
                router.on_solid((sx0 + 1, y_sp, z_sp), DUST)?;
                router
                    .tile
                    .build
                    .labels
                    .insert((sx0 + 1, y_sp, z_sp), format!("{spine_name}_sp"));
                router.path(
                    &format!("{spine_name}_sp"),
                    &[(sx0 + 1, y_sp, z_sp), spine_end],
                    false,
                    false,
                )?;

                for (slot, &ji) in idxs.iter().enumerate() {
                    let mut tx = sx0 + 2 + (slot as i32) * 6;
                    if router
                        .tile
                        .build
                        .cells
                        .get(&(tx, y_sp, z_sp))
                        .is_some_and(|s| s.starts_with("minecraft:repeater"))
                    {
                        tx += 1;
                    }
                    let tap_pt = (tx, y_sp, z_sp);
                    job_src_override[ji] = (tap_pt, true);
                    active_rays.push((
                        ji,
                        PinRay {
                            pin: tap_pt,
                            dx: 0,
                            dz: 1,
                            len: 6,
                        },
                    ));
                    spine_feed_rays.push(PinRay {
                        pin: tap_pt,
                        dx: 0,
                        dz: 1,
                        len: 48,
                    });
                }

                let feed_rays: Vec<PinRay> = active_rays
                    .iter()
                    .filter(|(_, r)| r.pin != *src_pt)
                    .map(|(_, r)| *r)
                    .chain(spine_feed_rays.iter().copied())
                    .collect();
                let entry_target = (sx0, y_sp, z_sp);
                let from_shared = single_jobs[idxs[0]].from_shared_trunk;
                route_vctl_2d_or_basement(
                    &mut router,
                    &format!("{spine_name}_feed"),
                    *src_pt,
                    entry_target,
                    Dir::East,
                    false,
                    from_shared,
                    &feed_rays,
                    &mut ctl_z_cursor,
                    &mut neg_z_cursors,
                    &mut basement_y,
                )?;
                active_rays.retain(|(_, r)| r.pin != *src_pt);
            }
            if by_src.values().any(|v| v.len() >= 2) {
                ctl_z_cursor = ctl_z_cursor.max(base_spine_z + 14);
            }
        }

        // Route all single-bit VerticalControl jobs:
        // - Small boards (`<= 4` nets): keep compact direct `route_vctl_single_smart`.
        // - Large boards (`> 4` nets): 3-pass decoupled planar router:
        //   Pass 1 (`src -> ep1` drop towers, staggered straight-East for dense banks),
        //   Pass 2 (`ep2 -> dst` rise towers, local L-staircases highest-Y first & North-to-South),
        //   Pass 3 (`ep1.exit -> ep2.entry` in shallow first-fit basement planes + dedicated
        //   below-Pass-3 planes for balanced `vfan` clock/reset trees!).
        if single_jobs.len() <= 4 {
            let mut job_order: Vec<usize> = (0..single_jobs.len()).collect();
            job_order.sort_by(|&a, &b| {
                let ka = single_jobs[a].src.2.abs().max(single_jobs[a].dst.2.abs());
                let kb = single_jobs[b].src.2.abs().max(single_jobs[b].dst.2.abs());
                kb.cmp(&ka).then_with(|| a.cmp(&b))
            });
            for ji in job_order {
                let job = &single_jobs[ji];
                let (eff_src, on_spine) = job_src_override[ji];
                let job_rays: Vec<PinRay> = active_rays
                    .iter()
                    .filter(|&&(owner, _)| owner != ji)
                    .map(|(_, r)| *r)
                    .collect();
                route_vctl_single_smart(
                    &mut router,
                    &job.name,
                    eff_src,
                    job.dst,
                    job.src_aabb,
                    &plan.aabbs,
                    &job_rays,
                    &mut ctl_z_cursor,
                    &mut neg_z_cursors,
                    &mut used_stub_xs,
                    &crossings,
                    on_spine,
                    &mut basement_y,
                )?;
                active_rays.retain(|&(owner, _)| owner != ji);
            }
        } else {
            let n_jobs = single_jobs.len();
            // Identify multi-consumer `vfan` leaves so they get dedicated clean planes strictly
            // BELOW all non-vfan Pass 3 planes (preventing vfan feed wires from blocking Pass 2
            // rise towers and eliminating 10+ redundant Pass 1 drop towers!).
            let mut is_vfan_leaf = vec![false; n_jobs];
            for idxs in by_src.values() {
                if idxs.len() >= 2 {
                    for &ji in idxs {
                        is_vfan_leaf[ji] = true;
                    }
                }
            }

            // Bounded VCTL basement plane search:
            // Try `5` shallow planes first (eliminating 6-9 empty low-Y air layers = ~5M voxels!),
            // falling back transactionally to `6` shallow, `6` below `-11`, then `8` only if needed!
            let top_full_y = (board_min_macro_y - 3).min(-23);
            let plane_configs: Vec<Vec<i32>> = if plan.kind.is_compact_grid() {
                vec![
                    vec![-11, -14, -17, -20, top_full_y],
                    vec![-14, -17, -20, top_full_y, top_full_y - 3],
                    vec![-11, -14, -17, -20, top_full_y, top_full_y - 3],
                    vec![
                        -14,
                        -17,
                        -20,
                        top_full_y,
                        top_full_y - 3,
                        top_full_y - 6,
                    ],
                    vec![
                        -11,
                        -14,
                        -17,
                        -20,
                        top_full_y,
                        top_full_y - 3,
                        top_full_y - 6,
                    ],
                    vec![
                        -11,
                        -14,
                        -17,
                        -20,
                        top_full_y,
                        top_full_y - 3,
                        top_full_y - 6,
                        top_full_y - 9,
                    ],
                ]
            } else {
                let full: Vec<i32> = (0..8)
                    .map(|k| top_full_y - k * 3)
                    .filter(|&y| y >= -50)
                    .collect();
                if full.len() > 5 {
                    vec![
                        full[..5].to_vec(),
                        full[..6.min(full.len())].to_vec(),
                        full,
                    ]
                } else {
                    vec![full]
                }
            };

            let snap_tile = router.tile.clone();
            let snap_timing = router.timing.clone();
            let snap_planner = router.planner.clone();
            let snap_src_override = job_src_override.clone();
            let snap_active_rays = active_rays.clone();
            let snap_vfan_feed_gt = vfan_feed_gt.clone();
            let mut last_vctl_err: Option<HdlError> = None;

            for (cap_idx, plane_pool_cfg) in plane_configs.iter().enumerate() {
                if cap_idx > 0 {
                    router.tile = snap_tile.clone();
                    router.timing = snap_timing.clone();
                    router.planner = snap_planner.clone();
                    job_src_override = snap_src_override.clone();
                    active_rays = snap_active_rays.clone();
                    vfan_feed_gt = snap_vfan_feed_gt.clone();
                    vfan_groups.clear();
                }
                let plane_pool: Vec<i32> = plane_pool_cfg.clone();
                let plane_cap = plane_pool.len();
                let attempt_res: Result<(), HdlError> = (|| {
            let seg_cross = |a0: (i64, i64), a1: (i64, i64), b0: (i64, i64), b1: (i64, i64)| -> bool {
                let orient = |p: (i64, i64), q: (i64, i64), r: (i64, i64)| -> i128 {
                    ((q.0 - p.0) as i128) * ((r.1 - p.1) as i128)
                        - ((q.1 - p.1) as i128) * ((r.0 - p.0) as i128)
                };
                let o1 = orient(a0, a1, b0);
                let o2 = orient(a0, a1, b1);
                let o3 = orient(b0, b1, a0);
                let o4 = orient(b0, b1, a1);
                ((o1 > 0 && o2 < 0) || (o1 < 0 && o2 > 0))
                    && ((o3 > 0 && o4 < 0) || (o3 < 0 && o4 > 0))
            };
            let mut job_plane_idx: Vec<usize> = vec![usize::MAX; n_jobs];
            let mut plane_load: Vec<usize> = vec![0; plane_pool.len()];
            let mut color_order: Vec<usize> = (0..n_jobs).filter(|&i| !is_vfan_leaf[i]).collect();
            color_order.sort_by(|&a, &b| {
                let sa = job_src_override[a].0;
                let da = single_jobs[a].dst;
                let sb = job_src_override[b].0;
                let db = single_jobs[b].dst;
                let ea = plane_pool
                    .iter()
                    .filter(|&&yp| yp <= sa.1.min(da.1) - 3)
                    .count();
                let eb = plane_pool
                    .iter()
                    .filter(|&&yp| yp <= sb.1.min(db.1) - 3)
                    .count();
                let la = (sa.0 - da.0).abs() + (sa.2 - da.2).abs();
                let lb = (sb.0 - db.0).abs() + (sb.2 - db.2).abs();
                ea.cmp(&eb).then_with(|| lb.cmp(&la)).then_with(|| a.cmp(&b))
            });
            for ji in color_order {
                let s1 = (job_src_override[ji].0 .0 as i64, job_src_override[ji].0 .2 as i64);
                let d1 = (single_jobs[ji].dst.0 as i64, single_jobs[ji].dst.2 as i64);
                let mut used_by_conflict = vec![false; plane_pool.len()];
                for other in 0..n_jobs {
                    let c = job_plane_idx[other];
                    if c == usize::MAX {
                        continue;
                    }
                    let s2 = (
                        job_src_override[other].0 .0 as i64,
                        job_src_override[other].0 .2 as i64,
                    );
                    let d2 = (single_jobs[other].dst.0 as i64, single_jobs[other].dst.2 as i64);
                    let too_close = (s1.0 - s2.0).abs() + (s1.1 - s2.1).abs() < 7
                        || (d1.0 - d2.0).abs() + (d1.1 - d2.1).abs() < 7;
                    if seg_cross(s1, d1, s2, d2) || too_close {
                        used_by_conflict[c] = true;
                    }
                }
                let min_ep_y = job_src_override[ji].0 .1.min(single_jobs[ji].dst.1);
                let plane_ok = |c: usize| -> bool {
                    let yp = plane_pool[c];
                    yp <= min_ep_y - 3
                };
                // Balanced least-loaded conflict-free coloring across the compact fixed plane pool:
                // keeps total Y height fixed while halving congestion on every basement plane!
                let chosen = (0..plane_pool.len())
                    .filter(|&c| plane_ok(c) && !used_by_conflict[c])
                    .min_by_key(|&c| (plane_load[c], c))
                    .unwrap_or_else(|| {
                        (0..plane_pool.len())
                            .filter(|&c| plane_ok(c))
                            .min_by_key(|&c| (plane_load[c], c))
                            .unwrap_or(plane_pool.len() - 1)
                    });
                job_plane_idx[ji] = chosen;
                plane_load[chosen] += 1;
            }
            let mut job_yb: Vec<i32> = job_plane_idx
                .iter()
                .map(|&c| if c == usize::MAX { top_full_y } else { plane_pool[c] })
                .collect();
            let deepest_p3_y = (0..n_jobs)
                .filter(|&i| !is_vfan_leaf[i])
                .map(|i| job_yb[i])
                .min()
                .unwrap_or(top_full_y)
                .min(top_full_y);

            let mut ep1s: Vec<Option<(crate::routing::TowerEndpoints, NetTiming)>> =
                vec![None; n_jobs];
            let mut placed_base_rays: Vec<PinRay> = Vec::with_capacity(n_jobs * 2);

            // Place each multi-consumer `vfan` spine on its own dedicated plane STRICTLY BELOW
            // `deepest_p3_y` (`deepest_p3_y - 3, -6, ...`), centered along X between its consumers!
            // Non-vfan Pass 1/Pass 2 towers never even reach down to `y_sp`, AND vfan leaves route
            // directly from their spine tap on `y_sp` without any redundant Pass 1 drop tower!
            let mut spine_idx = 0i32;
            for (src_pt, idxs_raw) in &by_src {
                if idxs_raw.len() < 2 {
                    continue;
                }
                let min_dx = idxs_raw
                    .iter()
                    .map(|&ji| single_jobs[ji].dst.0)
                    .min()
                    .unwrap_or(src_pt.0);
                let max_dx = idxs_raw
                    .iter()
                    .map(|&ji| single_jobs[ji].dst.0)
                    .max()
                    .unwrap_or(src_pt.0);
                let x_center = (min_dx + max_dx) / 2;
                let y_sp = deepest_p3_y - 3 - spine_idx * 3;
                let z_sp = src_pt.2.max(0) + 20 + spine_idx * 14;
                spine_idx += 1;
                let mut idxs = idxs_raw.clone();
                idxs.sort_by(|&a, &b| {
                    let ang = |ji: usize| -> f64 {
                        let d = single_jobs[ji].dst;
                        let dx = (d.0 - x_center) as f64;
                        let dy = (z_sp - d.2) as f64;
                        if dy >= 0.0 {
                            dy.atan2(dx) // North half: π (West) .. 0 (East), sort descending!
                        } else {
                            // South half: sort ascending X after/between cleanly via `-π - atan2`
                            -std::f64::consts::PI - dy.atan2(dx)
                        }
                    };
                    ang(b).total_cmp(&ang(a)).then_with(|| a.cmp(&b))
                });
                let idxs = &idxs;
                let k = idxs.len();
                let spine_len = (k as i32) * 6 + 2;
                let mut sx0 = x_center - spine_len / 2;
                while (0..=spine_len + 4).any(|dx| {
                    (-2..=2).any(|dz| {
                        router
                            .tile
                            .build
                            .cells
                            .contains_key(&(sx0 + dx - 2, y_sp, z_sp + dz))
                            || router
                                .tile
                                .build
                                .cells
                                .contains_key(&(sx0 + dx - 2, y_sp - 1, z_sp + dz))
                    })
                }) {
                    sx0 += 6;
                }

                let spine_name = format!("vfan_{}", single_jobs[idxs[0]].name);
                let spine_end = (sx0 + spine_len, y_sp, z_sp);
                router.on_solid((sx0 + 1, y_sp, z_sp), DUST)?;
                router
                    .tile
                    .build
                    .labels
                    .insert((sx0 + 1, y_sp, z_sp), format!("{spine_name}_sp"));
                router.path(
                    &format!("{spine_name}_sp"),
                    &[(sx0 + 1, y_sp, z_sp), spine_end],
                    false,
                    false,
                )?;

                let mut spine_base_rays: Vec<PinRay> = Vec::new();
                for (slot, &ji) in idxs.iter().enumerate() {
                    let mut tx = sx0 + 2 + (slot as i32) * 6;
                    if router
                        .tile
                        .build
                        .cells
                        .get(&(tx, y_sp, z_sp))
                        .is_some_and(|s| s.starts_with("minecraft:repeater"))
                    {
                        tx += 1;
                    }
                    let tap_pt = (tx, y_sp, z_sp);
                    job_src_override[ji] = (tap_pt, true);
                    job_yb[ji] = y_sp;
                    ep1s[ji] = Some((
                        crate::routing::TowerEndpoints {
                            entry: tap_pt,
                            exit: tap_pt,
                            repeaters: 0,
                            delay_gt: 0,
                        },
                        NetTiming::new(format!("{}_sp", single_jobs[ji].name), 0, 0, 0, 0),
                    ));
                    let r = PinRay {
                        pin: tap_pt,
                        dx: 0,
                        dz: 1,
                        len: 8,
                    };
                    spine_base_rays.push(r);
                    placed_base_rays.push(r);
                }

                // Drop ONCE from `src_pt` down to `y_sp` and route directly in `y_sp` to `(sx0, y_sp, z_sp)`!
                let from_shared = single_jobs[idxs[0]].from_shared_trunk;
                let feed_rays: Vec<PinRay> = active_rays
                    .iter()
                    .filter(|(_, r)| r.pin != *src_pt)
                    .map(|(_, r)| *r)
                    .chain(spine_base_rays.iter().copied())
                    .collect();
                let (p1, p2) =
                    find_vctl_departure(&router.tile, *src_pt, from_shared, *src_pt, *src_pt)
                        .ok_or_else(|| {
                            err(format!("vfan {spine_name}: no clear departure from {src_pt:?}"))
                        })?;
                let (tx1, tz1) = find_reachable_tower_site(
                    &router.tile,
                    p2,
                    y_sp.min(src_pt.1),
                    y_sp.max(src_pt.1),
                    false,
                    true,
                    *src_pt,
                    *src_pt,
                    *src_pt,
                    &feed_rays,
                    src_pt.2,
                );
                let ep_f = router.spiral_drop_down(
                    &format!("{spine_name}_fdrop"),
                    tx1,
                    tz1,
                    src_pt.1,
                    y_sp,
                    Dir::West,
                    Dir::South,
                )?;
                let e1_in1 = (ep_f.entry.0 - 1, src_pt.1, ep_f.entry.2);
                let e1_in2 = (ep_f.entry.0 - 2, src_pt.1, ep_f.entry.2);
                let leg1 = astar_2d_vctl(
                    &router.tile,
                    p2,
                    e1_in2,
                    src_pt.1,
                    dir_between(*src_pt, p1),
                    Some(e1_in1),
                    p2,
                    e1_in2,
                    e1_in2,
                    &feed_rays,
                )
                .ok_or_else(|| err(format!("vfan {spine_name}: leg1 {src_pt:?} -> {e1_in2:?} failed")))?;
                let mut raw1 = vec![*src_pt, p1];
                raw1.extend(leg1);
                raw1.push(e1_in1);
                let w1 = compress_waypoints(&raw1);
                let tf1 = router.path(&format!("{spine_name}_fl1"), &w1, true, true)?;

                let ep_s1 = (ep_f.exit.0, y_sp, ep_f.exit.2 + 1);
                let ep_s2 = (ep_f.exit.0, y_sp, ep_f.exit.2 + 2);
                let e_tgt = (sx0, y_sp, z_sp);
                let e_app1 = (sx0 - 1, y_sp, z_sp);
                let e_app2 = (sx0 - 2, y_sp, z_sp);
                let leg2 = astar_2d_vctl_fast(
                    &router.tile,
                    ep_s2,
                    e_app2,
                    y_sp,
                    Some(Dir::South),
                    Some(e_app1),
                    ep_s2,
                    e_app2,
                    e_app2,
                    &spine_base_rays,
                )
                .or_else(|| {
                    if active_deadline_expired() {
                        return None;
                    }
                    bidir_bfs_2d_vctl(
                        &router.tile,
                        ep_s2,
                        e_app2,
                        y_sp,
                        Some(Dir::South),
                        Some(e_app1),
                        ep_s2,
                        e_app2,
                        e_app2,
                        &spine_base_rays,
                    )
                });
                check_active_deadline("vertical fanout basement routing")?;
                let leg2 = leg2.ok_or_else(|| err(format!("vfan {spine_name}: basement leg2 {ep_s2:?} -> {e_app2:?} failed")))?;
                let mut raw2 = vec![ep_f.exit, ep_s1];
                raw2.extend(leg2);
                raw2.push(e_app1);
                raw2.push(e_tgt);
                let w2 = compress_waypoints(&raw2);
                let tf2 = router.path(&format!("{spine_name}_fl2"), &w2, true, true)?;
                let common_gt = tf1.delay_gt + ep_f.delay_gt + tf2.delay_gt;
                for &ji in idxs {
                    vfan_feed_gt[ji] = common_gt;
                }
                vfan_groups.push(idxs.clone());
                active_rays.retain(|(_, r)| r.pin != *src_pt);
            }

            // Pre-resolve destination pin info (`final_pt`, `entry_dir`, `dst_is_lever`).
            let mut dst_meta: Vec<(Point, Dir, bool)> = Vec::with_capacity(n_jobs);
            for job in &single_jobs {
                let dinfo = infer_input_info(&router.tile, &[job.dst]);
                let (ex, ez) = dinfo.entry_dir.delta();
                let (final_pt, dst_is_lever) = if dinfo.multi_reader_floor {
                    if router
                        .tile
                        .build
                        .cells
                        .get(&job.dst)
                        .is_some_and(|s| s.starts_with("minecraft:lever"))
                    {
                        router.replace(job.dst, DUST)?;
                        // Inherit an adjacent macro dust label (if any) so `check_crosstalk`
                        // recognizes this replaced pin cell as the same electrical net as the
                        // macro's internal input rail (e.g. `pc_reg.clk_in`, `rf.rf_int0`).
                        let inherited = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                            .into_iter()
                            .find_map(|(dx, dz)| {
                                let nb = (job.dst.0 + dx, job.dst.1, job.dst.2 + dz);
                                router
                                    .tile
                                    .build
                                    .cells
                                    .get(&nb)
                                    .filter(|s| s.starts_with("minecraft:redstone_wire"))
                                    .and_then(|_| router.tile.build.labels.get(&nb).cloned())
                            })
                            .unwrap_or_else(|| format!("{}_pin", job.name));
                        router.tile.build.labels.insert(job.dst, inherited);
                    }
                    ((job.dst.0 - ex, job.dst.1, job.dst.2 - ez), false)
                } else {
                    (job.dst, true)
                };
                dst_meta.push((final_pt, dinfo.entry_dir, dst_is_lever));
            }

            // Separate source rays vs destination rays so Pass 1 drops source rays as it goes
            // while keeping ALL destination rays protected until Pass 2!
            let mut src_rays: Vec<(usize, PinRay)> = Vec::with_capacity(n_jobs);
            let mut dst_rays: Vec<(usize, PinRay)> = Vec::with_capacity(n_jobs);
            for (ji, job) in single_jobs.iter().enumerate() {
                let (eff_src, on_spine) = job_src_override[ji];
                if let Some((p1, _)) =
                    find_vctl_departure(&router.tile, eff_src, on_spine, job.dst, job.dst)
                {
                    src_rays.push((
                        ji,
                        PinRay {
                            pin: eff_src,
                            dx: (p1.0 - eff_src.0).signum(),
                            dz: (p1.2 - eff_src.2).signum(),
                            len: 4,
                        },
                    ));
                }
                let (final_pt, entry_dir, _) = dst_meta[ji];
                let (ex, ez) = entry_dir.delta();
                dst_rays.push((
                    ji,
                    PinRay {
                        pin: final_pt,
                        dx: -ex,
                        dz: -ez,
                        len: 6,
                    },
                ));
            }

            // Detect dense East-exiting output pin banks (`>= 4` non-spine pins on the same `(x, y)`
            // face departing `+X` with `ΔZ >= 3`, e.g. decoder output arrays): assign each pin a
            // staggered straight-East grid column (`rank % 5`) and process closest column first so
            // all pins drop straight East into a compact local tower grid with ZERO turns!
            let mut dense_bank_groups: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
            for (ji, job) in single_jobs.iter().enumerate() {
                let (eff_src, on_spine) = job_src_override[ji];
                if !on_spine {
                    if let Some((p1, _)) =
                        find_vctl_departure(&router.tile, eff_src, on_spine, job.dst, job.dst)
                    {
                        if p1.0 == eff_src.0 + 1 && p1.2 == eff_src.2 {
                            dense_bank_groups
                                .entry((eff_src.0, eff_src.1))
                                .or_default()
                                .push(ji);
                        }
                    }
                }
            }
            let mut dense_bank_col: BTreeMap<usize, usize> = BTreeMap::new();
            for group in dense_bank_groups.values_mut() {
                if group.len() < 4 {
                    continue;
                }
                group.sort_by_key(|&ji| job_src_override[ji].0 .2);
                let min_dz = group
                    .windows(2)
                    .map(|w| job_src_override[w[1]].0 .2 - job_src_override[w[0]].0 .2)
                    .min()
                    .unwrap_or(0);
                if min_dz >= 3 {
                    let n_cols = if group.len() >= 10 { 3 } else { 3.min(group.len()) };
                    for (rank, &ji) in group.iter().enumerate() {
                        dense_bank_col.insert(ji, rank % n_cols);
                    }
                }
            }

            // ---- Pass 1: `src -> ep1` drop towers ----
            // Process dense-bank pins first (closest staggered column `c = 0..5` first so earlier
            // straight-East wires stop short of later columns' towers!), then remaining pins
            // sorted outermost `|src.2|` inward!
            let mut src_order: Vec<usize> = (0..n_jobs).collect();
            src_order.sort_by(|&a, &b| {
                let da = dense_bank_col.get(&a).copied();
                let db = dense_bank_col.get(&b).copied();
                match (da, db) {
                    (Some(ca), Some(cb)) => ca
                        .cmp(&cb)
                        .then_with(|| job_src_override[a].0 .2.cmp(&job_src_override[b].0 .2)),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => job_src_override[b]
                        .0
                         .2
                        .abs()
                        .cmp(&job_src_override[a].0 .2.abs())
                        .then_with(|| a.cmp(&b)),
                }
            });
            for ji in src_order {
                if ep1s[ji].is_some() {
                    src_rays.retain(|&(owner, _)| owner != ji);
                    continue;
                }
                let job = &single_jobs[ji];
                let (eff_src, on_spine) = job_src_override[ji];
                let y_b = job_yb[ji];
                let z_t1 = if eff_src.1 < 0 {
                    if eff_src.2 < 0 {
                        let z = neg_z_cursors.0;
                        neg_z_cursors.0 -= 10;
                        z
                    } else {
                        let z = neg_z_cursors.1;
                        neg_z_cursors.1 += 10;
                        z
                    }
                } else {
                    let z = ctl_z_cursor;
                    ctl_z_cursor += 10;
                    z
                };
                let rays: Vec<PinRay> = src_rays
                    .iter()
                    .filter(|&&(owner, _)| owner != ji)
                    .chain(dst_rays.iter())
                    .map(|(_, r)| *r)
                    .chain(placed_base_rays.iter().copied())
                    .collect();

                // Fast straight-East staggered tower placement for dense output banks!
                // Try compact 6-block staggered pitch (`eff_src.0 + 5 + col_slot * 6`) first so
                // `y >= 0` dense banks drop cleanly inside a compact 22-block East alley!
                if let Some(&col_slot) = dense_bank_col.get(&ji) {
                    let tz = eff_src.2 - 1;
                    let mut chosen_tx = None;
                    let mut cand_txs: Vec<i32> = Vec::with_capacity(12);
                    for shift in 0..4 {
                        cand_txs.push(eff_src.0 + 5 + (col_slot as i32) * 6 + shift * 20);
                    }
                    for shift in 0..8 {
                        cand_txs.push(eff_src.0 + 10 + (col_slot as i32) * 10 + shift * 50);
                    }
                    for tx in cand_txs {
                        let cells = &router.tile.build.cells;
                        // 1) Check 3x3 tower shaft + 1-block isolation `[tx-1..=tx+3] x [y_b-2..=eff_src.1+2] x [tz-1..=tz+3]`
                        //    Note `[tz-1..=tz+3] = [pin.2-2..=pin.2+2]`, strictly clear of adjacent `pin.2 ± 3` wires!
                        let mut shaft_ok = true;
                        'shaft: for dx in -1..=3 {
                            for dz in -1..=3 {
                                for yy in (y_b - 2)..=(eff_src.1 + 2) {
                                    if cells.contains_key(&(tx + dx, yy, tz + dz)) {
                                        shaft_ok = false;
                                        break 'shaft;
                                    }
                                }
                            }
                        }
                        if !shaft_ok {
                            continue;
                        }
                        // 2) Check South basement exit zone `[tx-1..=tx+3] x [y_b-2..=y_b+1] x [tz+3..=tz+7]`
                        //    and ensure zero overlap with `dst_rays` or `placed_base_rays`.
                        let mut exit_ok = true;
                        'ex: for dx in -1..=3 {
                            for dz in 3..=7 {
                                let p_ex = (tx + dx, y_b, tz + dz);
                                if hits_pin_ray(p_ex, &rays) {
                                    exit_ok = false;
                                    break 'ex;
                                }
                                for yy in (y_b - 2)..=(y_b + 1) {
                                    if cells.contains_key(&(tx + dx, yy, tz + dz)) {
                                        exit_ok = false;
                                        break 'ex;
                                    }
                                }
                            }
                        }
                        if !exit_ok {
                            continue;
                        }
                        // Ensure shaft doesn't overlap any `dst_ray` or `placed_base_ray` across its Y span.
                        let hits_other_ray = dst_rays
                            .iter()
                            .map(|(_, r)| r)
                            .chain(placed_base_rays.iter())
                            .any(|r| {
                                if r.pin.1 < y_b - 1 || r.pin.1 > eff_src.1 + 1 {
                                    return false;
                                }
                                let rx0 = r.pin.0.min(r.pin.0 + r.dx * r.len) - 1;
                                let rx1 = r.pin.0.max(r.pin.0 + r.dx * r.len) + 1;
                                let rz0 = r.pin.2.min(r.pin.2 + r.dz * r.len) - 1;
                                let rz1 = r.pin.2.max(r.pin.2 + r.dz * r.len) + 1;
                                tx + 3 >= rx0 && tx - 3 <= rx1 && tz + 3 >= rz0 && tz - 1 <= rz1
                            });
                        if hits_other_ray {
                            continue;
                        }
                        // 3) Check straight-East wire `[eff_src ..= (tx - 1, eff_src.1, eff_src.2)]` is 100% clear!
                        let wire_end = (tx - 1, eff_src.1, eff_src.2);
                        if !vctl_path_clear(
                            &router.tile,
                            &[eff_src, wire_end],
                            false,
                            eff_src,
                            eff_src,
                            eff_src,
                            &rays,
                        ) {
                            continue;
                        }
                        chosen_tx = Some(tx);
                        break;
                    }
                    if let Some(tx1) = chosen_tx {
                        let ep1 = router.spiral_drop_down(
                            &format!("{}_b1", job.name),
                            tx1,
                            tz,
                            eff_src.1,
                            y_b,
                            Dir::West,
                            Dir::South,
                        )?;
                        let e1_in1 = (ep1.entry.0 - 1, eff_src.1, ep1.entry.2);
                        let t1 = router.path(
                            &format!("{}_l1", job.name),
                            &[eff_src, e1_in1],
                            true,
                            true,
                        )?;
                        placed_base_rays.push(PinRay {
                            pin: ep1.exit,
                            dx: 0,
                            dz: 1,
                            len: 6,
                        });
                        ep1s[ji] = Some((ep1, t1));
                        src_rays.retain(|&(owner, _)| owner != ji);
                        continue;
                    }
                }

                let (p1, p2) =
                    find_vctl_departure(&router.tile, eff_src, on_spine, eff_src, eff_src)
                        .ok_or_else(|| {
                            err(format!("vctl {}: no clear departure from {eff_src:?}", job.name))
                        })?;
                let (tx1, tz1) = find_reachable_tower_site(
                    &router.tile,
                    p2,
                    y_b.min(eff_src.1),
                    y_b.max(eff_src.1),
                    y_b > eff_src.1,
                    true,
                    eff_src,
                    eff_src,
                    eff_src,
                    &rays,
                    z_t1,
                );
                let ep1 = router.spiral_drop_down(
                    &format!("{}_b1", job.name),
                    tx1,
                    tz1,
                    eff_src.1,
                    y_b,
                    Dir::West,
                    Dir::South,
                )?;
                let e1_in1 = (ep1.entry.0 - 1, eff_src.1, ep1.entry.2);
                let e1_in2 = (ep1.entry.0 - 2, eff_src.1, ep1.entry.2);
                let leg1 = astar_2d_vctl(
                    &router.tile,
                    p2,
                    e1_in2,
                    eff_src.1,
                    dir_between(eff_src, p1),
                    Some(e1_in1),
                    p2,
                    e1_in2,
                    e1_in2,
                    &rays,
                )
                .ok_or_else(|| {
                    err(format!(
                        "vctl {}: 2D A* leg1 {eff_src:?} p1={p1:?} p2={p2:?}(clr={},ray={}) -> e1_in2={e1_in2:?}(clr={},ray={}) ep1={:?} failed",
                        job.name,
                        vctl_cell_clear(&router.tile, p2, eff_src, ep1.entry, e1_in1),
                        hits_pin_ray(p2, &rays),
                        vctl_cell_clear(&router.tile, e1_in2, eff_src, ep1.entry, e1_in1),
                        hits_pin_ray(e1_in2, &rays),
                        ep1.entry,
                    ))
                })?;
                let mut raw1 = vec![eff_src, p1];
                raw1.extend(leg1);
                raw1.push(e1_in1);
                let w1 = compress_waypoints(&raw1);
                let t1 = router.path(&format!("{}_l1", job.name), &w1, true, true)?;
                placed_base_rays.push(PinRay {
                    pin: ep1.exit,
                    dx: 0,
                    dz: 1,
                    len: 6,
                });
                ep1s[ji] = Some((ep1, t1));
                src_rays.retain(|&(owner, _)| owner != ji);
            }

            // ---- Pass 2: `ep2 -> dst` rise towers ----
            // Sort highest `y` first (so shallower pins get first access to tight alleys above
            // deeper open under-macro space!), then ascending `z` (North-to-South, matching
            // `glow_riser_up`'s South exit so earlier towers/wires stay strictly North of
            // unrouted South pins!).
            let mut dst_order: Vec<usize> = (0..n_jobs).collect();
            dst_order.sort_by(|&a, &b| {
                dst_meta[b]
                    .0
                     .1
                    .cmp(&dst_meta[a].0 .1)
                    .then_with(|| dst_meta[a].0 .2.cmp(&dst_meta[b].0 .2))
                    .then_with(|| a.cmp(&b))
            });
            let mut ep2s: Vec<Option<(crate::routing::TowerEndpoints, NetTiming)>> =
                vec![None; n_jobs];
            for ji in dst_order {
                let job = &single_jobs[ji];
                let (final_pt, entry_dir, dst_is_lever) = dst_meta[ji];
                let (ex, ez) = entry_dir.delta();
                let approach1 = (final_pt.0 - ex, final_pt.1, final_pt.2 - ez);
                let approach2 = (final_pt.0 - 2 * ex, final_pt.1, final_pt.2 - 2 * ez);
                let exempt_c = if dst_is_lever { final_pt } else { job.dst };
                let y_b = job_yb[ji];
                let z_t2 = if final_pt.1 < 0 {
                    if final_pt.2 < 0 {
                        let z = neg_z_cursors.0;
                        neg_z_cursors.0 -= 10;
                        z
                    } else {
                        let z = neg_z_cursors.1;
                        neg_z_cursors.1 += 10;
                        z
                    }
                } else {
                    let z = ctl_z_cursor;
                    ctl_z_cursor += 10;
                    z
                };
                let rays: Vec<PinRay> = dst_rays
                    .iter()
                    .filter(|&&(owner, _)| owner != ji)
                    .map(|(_, r)| *r)
                    .chain(placed_base_rays.iter().copied())
                    .collect();

                // Fast local L-staircase tower placement for West-entering (`Dir::East`) pins:
                // places `glow_riser_up` directly North-West of `final_pt` so its South exit drops
                // cleanly to `final_pt.2` and turns straight East into the pin with ZERO enclosures!
                let mut fast_placed = false;
                if entry_dir == Dir::East && final_pt.1 > y_b {
                    let cells = &router.tile.build.cells;
                    'stair: for z_off in [6i32, 5, 7, 8] {
                        let tz = final_pt.2 - z_off;
                        for dx in 5..=80 {
                            let tx = final_pt.0 - dx;
                            // Don't march West outside the board's macro West edge!
                            if tx < board_min_x - 2 {
                                break;
                            }
                            // 1) Check `glow_riser_up` shaft + West blister `[tx-3..=tx+2] x [y_b-2..=final_pt.1+2] x [tz-1..=tz+1]`
                            let mut ok = true;
                            's1: for ddx in -3..=2 {
                                for ddz in -1..=1 {
                                    for yy in (y_b - 2)..=(final_pt.1 + 2) {
                                        if cells.contains_key(&(tx + ddx, yy, tz + ddz)) {
                                            ok = false;
                                            break 's1;
                                        }
                                    }
                                }
                            }
                            if !ok {
                                continue;
                            }
                            // 2) Check South exit stub at `final_pt.1`: `[tx-1..=tx+2] x [tz+1..=tz+3]`
                            's2: for ddx in -1..=2 {
                                for ddz in 1..=3 {
                                    for yy in (final_pt.1 - 2)..=(final_pt.1 + 1) {
                                        if cells.contains_key(&(tx + ddx, yy, tz + ddz)) {
                                            ok = false;
                                            break 's2;
                                        }
                                    }
                                }
                            }
                            if !ok {
                                continue;
                            }
                            // 3) Check West basement entry `[tx-6..=tx-2] x [y_b] x [tz-1..=tz+1]`
                            for ddx in -6..=-2 {
                                let pb = (tx + ddx, y_b, tz);
                                if hits_pin_ray(pb, &rays)
                                    || !vctl_cell_clear(&router.tile, pb, final_pt, final_pt, exempt_c)
                                {
                                    ok = false;
                                    break;
                                }
                            }
                            if !ok {
                                continue;
                            }
                            // 4) Ensure shaft doesn't intersect any unrouted `dst_ray` or `placed_base_ray`
                            //    (extend ray length to `>= 12` for tower bodies so a higher-Y shaft never
                            //    plugs a lower-Y pin's horizontal escape alley!).
                            let hits_ray = rays.iter().any(|r| {
                                if r.pin.1 < y_b - 1 || r.pin.1 > final_pt.1 + 1 {
                                    return false;
                                }
                                let eff_len = r.len.max(12);
                                let rx0 = r.pin.0.min(r.pin.0 + r.dx * eff_len) - 1;
                                let rx1 = r.pin.0.max(r.pin.0 + r.dx * eff_len) + 1;
                                let rz0 = r.pin.2.min(r.pin.2 + r.dz * eff_len) - 1;
                                let rz1 = r.pin.2.max(r.pin.2 + r.dz * eff_len) + 1;
                                tx + 2 >= rx0 && tx - 3 <= rx1 && tz + 3 >= rz0 && tz - 2 <= rz1
                            });
                            if hits_ray {
                                continue;
                            }
                            // 5) Check L-path clear for BOTH possible exit columns (`tx` and `tx + 1`)!
                            let mut lpath_ok = true;
                            for exit_x in [tx, tx + 1] {
                                let p_start = (exit_x, final_pt.1, tz + 2);
                                let p_corner = (exit_x, final_pt.1, final_pt.2);
                                let lpts = [p_start, p_corner, approach1];
                                if !vctl_path_clear(
                                    &router.tile,
                                    &lpts,
                                    false,
                                    final_pt,
                                    final_pt,
                                    exempt_c,
                                    &rays,
                                ) {
                                    lpath_ok = false;
                                    break;
                                }
                            }
                            if !lpath_ok {
                                continue;
                            }
                            // Place `glow_riser_up` and route the clean 1-turn L-path directly!
                            let ep2 = router.glow_riser_up(
                                &format!("{}_b2", job.name),
                                tx,
                                tz,
                                y_b,
                                final_pt.1,
                                Dir::West,
                                Dir::South,
                            )?;
                            let w3 = compress_waypoints(&[
                                ep2.exit,
                                (ep2.exit.0, final_pt.1, final_pt.2),
                                final_pt,
                            ]);
                            let t3 = router.path(&format!("{}_l3", job.name), &w3, true, true)?;
                            placed_base_rays.push(PinRay {
                                pin: ep2.entry,
                                dx: -1,
                                dz: 0,
                                len: 6,
                            });
                            ep2s[ji] = Some((ep2, t3));
                            dst_rays.retain(|&(owner, _)| owner != ji);
                            fast_placed = true;
                            break 'stair;
                        }
                    }
                }
                if fast_placed {
                    continue;
                }

                let (tx2, tz2) = find_reachable_tower_site(
                    &router.tile,
                    approach2,
                    y_b.min(final_pt.1),
                    y_b.max(final_pt.1),
                    true,
                    false,
                    final_pt,
                    final_pt,
                    exempt_c,
                    &rays,
                    z_t2,
                );
                let ep2 = router.glow_riser_up(
                    &format!("{}_b2", job.name),
                    tx2,
                    tz2,
                    y_b,
                    final_pt.1,
                    Dir::West,
                    Dir::South,
                )?;
                let ep2_s1 = (ep2.exit.0, final_pt.1, ep2.exit.2 + 1);
                let ep2_s2 = (ep2.exit.0, final_pt.1, ep2.exit.2 + 2);
                let leg3 = astar_2d_vctl(
                    &router.tile,
                    ep2_s2,
                    approach2,
                    final_pt.1,
                    Some(Dir::South),
                    Some(approach1),
                    ep2_s2,
                    final_pt,
                    exempt_c,
                    &rays,
                )
                .ok_or_else(|| {
                    let mut fast_why = Vec::new();
                    if entry_dir == Dir::East {
                        let tz = final_pt.2 - 6;
                        for dx in [5, 8, 12, 16, 20, 25] {
                            let tx = final_pt.0 - dx;
                            let mut reason = "ok";
                            'c1: for ddx in -3..=2 {
                                for ddz in -1..=1 {
                                    for yy in (y_b - 2)..=(final_pt.1 + 2) {
                                        if router.tile.build.cells.contains_key(&(tx + ddx, yy, tz + ddz)) {
                                            reason = "shaft";
                                            break 'c1;
                                        }
                                    }
                                }
                            }
                            if reason == "ok" {
                                for ddx in -6..=-2 {
                                    let pb = (tx + ddx, y_b, tz);
                                    if hits_pin_ray(pb, &rays) || !vctl_cell_clear(&router.tile, pb, final_pt, final_pt, exempt_c) {
                                        reason = "base_in";
                                        break;
                                    }
                                }
                            }
                            if reason == "ok" {
                                for exit_x in [tx, tx + 1] {
                                    let lpts = [(exit_x, final_pt.1, tz + 2), (exit_x, final_pt.1, final_pt.2), approach1];
                                    if !vctl_path_clear(&router.tile, &lpts, false, final_pt, final_pt, exempt_c, &rays) {
                                        reason = "lpath";
                                        break;
                                    }
                                }
                            }
                            fast_why.push(format!("tx={tx}:{reason}"));
                        }
                    }
                    err(format!(
                        "vctl {}: 2D A* leg3 ep2_s2={ep2_s2:?} -> approach2={approach2:?}(clr={},a1_clr={}) (final={final_pt:?}, yb={y_b}) fast={fast_why:?} failed",
                        job.name,
                        vctl_cell_clear(&router.tile, approach2, ep2_s2, final_pt, exempt_c),
                        vctl_cell_clear(&router.tile, approach1, ep2_s2, final_pt, exempt_c),
                    ))
                })?;
                let mut raw3 = vec![ep2.exit, ep2_s1];
                raw3.extend(leg3);
                raw3.push(approach1);
                raw3.push(final_pt);
                let w3 = compress_waypoints(&raw3);
                let t3 = router.path(&format!("{}_l3", job.name), &w3, true, true)?;
                placed_base_rays.push(PinRay {
                    pin: ep2.entry,
                    dx: -1,
                    dz: 0,
                    len: 6,
                });
                ep2s[ji] = Some((ep2, t3));
                dst_rays.retain(|&(owner, _)| owner != ji);
            }

            // ---- Pass 3: `ep1.exit -> ep2.entry` in the compact open basement! ----
            // Determine launch direction for each job: Pass 1 drop towers always exit South (`+1`),
            // while direct `vfan` spine taps launch toward their destination (`North` if `ep2.entry.2 < tap.2`,
            // `South` otherwise) so leaves never wrap around sibling taps or the spine feed!
            let mut launch_dz: Vec<i32> = vec![1; n_jobs];
            for ji in 0..n_jobs {
                if is_vfan_leaf[ji] {
                    let (ep1, _) = ep1s[ji].as_ref().unwrap();
                    let (ep2, _) = ep2s[ji].as_ref().unwrap();
                    launch_dz[ji] = if ep2.entry.2 < ep1.exit.2 { -1 } else { 1 };
                }
            }
            let mut base_rays: Vec<(usize, PinRay)> = Vec::with_capacity(n_jobs * 2);
            for ji in 0..n_jobs {
                let (ep1, _) = ep1s[ji].as_ref().unwrap();
                let (ep2, _) = ep2s[ji].as_ref().unwrap();
                base_rays.push((
                    ji,
                    PinRay {
                        pin: ep1.exit,
                        dx: 0,
                        dz: launch_dz[ji],
                        len: if is_vfan_leaf[ji] { 8 } else { 4 },
                    },
                ));
                base_rays.push((
                    ji,
                    PinRay {
                        pin: ep2.entry,
                        dx: -1,
                        dz: 0,
                        len: 4,
                    },
                ));
            }
            let mut job_w2s: Vec<Vec<Point>> = vec![Vec::new(); n_jobs];
            let mut job_total_gt: Vec<u32> = vec![0; n_jobs];
            let mut job_total_rep: Vec<usize> = vec![0; n_jobs];
            let mut job_total_len: Vec<usize> = vec![0; n_jobs];
            for ji in 0..n_jobs {
                let job = &single_jobs[ji];
                let y_b = job_yb[ji];
                let (ep1, t1) = ep1s[ji].as_ref().unwrap();
                let (ep2, t3) = ep2s[ji].as_ref().unwrap();
                let ldz = launch_dz[ji];
                let ldir = if ldz < 0 { Dir::North } else { Dir::South };
                let ep1_s1 = (ep1.exit.0, y_b, ep1.exit.2 + ldz);
                let ep1_s2 = (ep1.exit.0, y_b, ep1.exit.2 + 2 * ldz);
                let e2_in1 = (ep2.entry.0 - 1, y_b, ep2.entry.2);
                let e2_in2 = (ep2.entry.0 - 2, y_b, ep2.entry.2);
                let rays: Vec<PinRay> = base_rays
                    .iter()
                    .filter(|&&(owner, _)| owner != ji)
                    .map(|(_, r)| *r)
                    .collect();
                let leg2 = astar_2d_vctl_fast(
                    &router.tile,
                    ep1_s2,
                    e2_in2,
                    y_b,
                    Some(ldir),
                    Some(e2_in1),
                    ep1_s2,
                    e2_in2,
                    e2_in2,
                    &rays,
                )
                .or_else(|| {
                    if active_deadline_expired() {
                        return None;
                    }
                    bidir_bfs_2d_vctl(
                        &router.tile,
                        ep1_s2,
                        e2_in2,
                        y_b,
                        Some(ldir),
                        Some(e2_in1),
                        ep1_s2,
                        e2_in2,
                        e2_in2,
                        &rays,
                    )
                });
                check_active_deadline("vertical control basement routing")?;
                let leg2 = leg2.ok_or_else(|| {
                    let reach_count = |seed: Point| -> usize {
                        let mut vis = std::collections::HashSet::new();
                        let mut q = std::collections::VecDeque::new();
                        vis.insert((seed.0, seed.2));
                        q.push_back((seed.0, seed.2));
                        while let Some((cx, cz)) = q.pop_front() {
                            if vis.len() >= 2000 {
                                break;
                            }
                            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                                let np = (cx + dx, y_b, cz + dz);
                                if vis.contains(&(np.0, np.2)) {
                                    continue;
                                }
                                if !hits_pin_ray(np, &rays)
                                    && vctl_cell_clear(&router.tile, np, ep1.exit, ep2.entry, e2_in1)
                                {
                                    vis.insert((np.0, np.2));
                                    q.push_back((np.0, np.2));
                                }
                            }
                        }
                        vis.len()
                    };
                    err(format!(
                        "vctl {}: basement leg2 {y_b} ({ep1_s2:?}(reach={}) -> {e2_in2:?}(reach={})) failed",
                        job.name,
                        reach_count(ep1_s2),
                        reach_count(e2_in2),
                    ))
                })?;
                let mut raw2 = vec![ep1.exit, ep1_s1];
                raw2.extend(leg2);
                raw2.push(e2_in1);
                let w2 = compress_waypoints(&raw2);
                let t2 = router.path(&format!("{}_l2", job.name), &w2, true, true)?;
                let tot_rep =
                    t1.repeaters + ep1.repeaters + t2.repeaters + ep2.repeaters + t3.repeaters;
                let tot_len = t1.length + t2.length + t3.length;
                let tot_gt = vfan_feed_gt[ji]
                    + t1.delay_gt
                    + ep1.delay_gt
                    + t2.delay_gt
                    + ep2.delay_gt
                    + t3.delay_gt;
                job_w2s[ji] = w2;
                job_total_gt[ji] = tot_gt;
                job_total_rep[ji] = tot_rep;
                job_total_len[ji] = tot_len;
                router.timing.record(NetTiming::new(
                    &job.name,
                    tot_rep,
                    0,
                    tot_len,
                    tot_gt,
                ));
                base_rays.retain(|&(owner, _)| owner != ji);
            }

            // Equalize skew ONLY on high-fanout synchronous distribution groups (`>= 3` leaves,
            // e.g. clock/reset trees), skipping unnecessary equalization on 2-leaf status/control nets!
            for group in &vfan_groups {
                if group.len() < 3 {
                    continue;
                }
                let max_gt = group.iter().map(|&ji| job_total_gt[ji]).max().unwrap_or(0);
                for &ji in group {
                    let mut need = max_gt.saturating_sub(job_total_gt[ji]);
                    if need < 2 {
                        continue;
                    }
                    let mut added_total = 0u32;
                    for seg in job_w2s[ji].windows(2) {
                        if need < 2 {
                            break;
                        }
                        let a = seg[0];
                        let b = seg[1];
                        let seg_len = (b.0 - a.0).abs() + (b.2 - a.2).abs();
                        if seg_len < 4 {
                            continue;
                        }
                        let dx = (b.0 - a.0).signum();
                        let dz = (b.2 - a.2).signum();
                        let start = (a.0 + dx, a.1, a.2 + dz);
                        // Try adding as much of `need` as fits cleanly on this straight segment.
                        let mut try_gt = (need / 2) * 2;
                        while try_gt >= 2 {
                            if let Ok(added) = router.equalize_delay(start, dx, dz, try_gt) {
                                added_total += added;
                                need = need.saturating_sub(added);
                                break;
                            }
                            try_gt /= 2;
                            try_gt = (try_gt / 2) * 2;
                        }
                    }
                    if added_total > 0 {
                        job_total_gt[ji] += added_total;
                        router.timing.record(NetTiming::new(
                            &single_jobs[ji].name,
                            job_total_rep[ji],
                            0,
                            job_total_len[ji],
                            job_total_gt[ji],
                        ));
                    }
                }
            }
            Ok(())
                })();
                match attempt_res {
                    Ok(()) => {
                        let is_last = cap_idx + 1 == plane_configs.len();
                        if is_last || check_crosstalk(&router.tile).is_empty() {
                            last_vctl_err = None;
                            break;
                        }
                        last_vctl_err = Some(err(format!(
                            "vctl plane_cap={plane_cap} produced DRC violations"
                        )));
                    }
                    Err(e) => {
                        last_vctl_err = Some(e);
                    }
                }
            }
            if let Some(e) = last_vctl_err {
                return Err(e);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Phase 6: Exhaustive Crosstalk DRC & Quality Metric Evaluation.
    // -------------------------------------------------------------------------
    let vctl_blocks = router
        .tile
        .build
        .cells
        .len()
        .saturating_sub(post_channel_blocks);
    check_active_deadline("crosstalk DRC")?;
    let drc_issues = check_crosstalk(&router.tile);
    let blocks = router.planner.total_blocks(&router.tile);
    let volume = router.planner.bounding_volume(&router.tile);
    let (b_lo, b_hi) = if router.tile.build.cells.is_empty() {
        ((0, 0, 0), (-1, -1, -1))
    } else {
        router.tile.build.bounds()
    };
    if std::env::var_os("AUTOPLAN_DEBUG").is_some() && plan.kind.is_compact_grid() {
        eprintln!(
            "  [grid_debug:{}] bounds=({}..={}, {}..={}, {}..={}) macro_z=({}..={})",
            plan.kind.name(),
            b_lo.0, b_hi.0, b_lo.1, b_hi.1, b_lo.2, b_hi.2, board_min_z, board_max_z
        );
        for bp in &bus_plans {
            let b = &buses[bp.bus_idx];
            let gt = router
                .timing
                .get(&b.name)
                .map(|t| t.delay_gt)
                .or_else(|| {
                    (0..bp.width)
                        .filter_map(|bit| router.timing.get(&format!("{}_{bit}", b.name)))
                        .map(|t| t.delay_gt)
                        .max()
                })
                .unwrap_or(0);
            let z_disp = if let Some(host_idx) = bp.or_trunk_tap {
                bus_plans[host_idx].z_lane
            } else {
                bp.z_lane
            };
            eprintln!(
                "    chan {:20} w={:2} {:?} x=[{}..{}] z_lane={} z=[{}..{}] gt={}",
                b.name, bp.width, bp.channel, bp.x_out, bp.x_in, z_disp, bp.z_out, bp.z_in, gt
            );
        }
        for name in ["clk_pc", "clk_done", "clk_rf", "clk_y", "rst_pc", "rst_done", "rst_dec", "rst_pc_ctrl"] {
            if let Some(nt) = router.timing.get(name) {
                eprintln!("    vctl {:16} delay={} gt len={}", name, nt.delay_gt, nt.length);
            }
        }
    }
    let dims = (b_hi.0 - b_lo.0 + 1, b_hi.1 - b_lo.1 + 1, b_hi.2 - b_lo.2 + 1);
    let fill_density_pct = router.planner.fill_density_pct(&router.tile);
    let max_bus_delay_gt = router.timing.max_delay_gt();

    // Measure each lane of the declared slices, including fanout to control inputs.
    let (logic_radius, logic_density) = density::measures(prepared, &plan.origins, dims);
    let mut lane_jog = 0u64;
    let mut aligned_bits = 0;
    let mut weighted_hpwl = 0u64;
    for bus in &buses[..orig_bus_count] {
        let fi = name_to_idx[&bus.from_inst];
        let ti = name_to_idx[&bus.to_inst];
        let src_pts = &router.tile.outputs[&format!("{}.{}", prepared[fi].spec.name, bus.from_port)];
        let dst_pts = &router.tile.inputs[&format!("{}.{}", prepared[ti].spec.name, bus.to_port)];
        let (sw, dw) = bus.resolve_ranges(src_pts.len(), dst_pts.len())?;
        let weight = u64::from(bus.weight.max(1));
        let from = &prepared[fi];
        let src_port = &from.tile.outputs[&bus.from_port];
        let to = &prepared[ti];
        let dst_port = &to.tile.inputs[&bus.to_port];
        let dir = infer_output_dir(&from.tile, src_port, (from.local_min, from.local_max));
        let entry = infer_input_info(&to.tile, dst_port).entry_dir;
        let (ux, uz) = dir.delta();
        for bit in 0..sw.max(dw) {
            let src = src_pts[bus.src_offset + bit % sw];
            let dst = dst_pts[bus.dst_offset + bit % dw];
            let dx = i64::from(dst.0) - i64::from(src.0);
            let dz = i64::from(dst.2) - i64::from(src.2);
            let dy = u64::from(src.1.abs_diff(dst.1));
            weighted_hpwl += weight * (dx.unsigned_abs() + dy + dz.unsigned_abs());
            if sw > 1 && bus.mode != BusRouteMode::VerticalControl {
                let along = dx * i64::from(ux) + dz * i64::from(uz);
                let across = dx * i64::from(uz) - dz * i64::from(ux);
                let jog = across.unsigned_abs() + dy;
                lane_jog += weight * jog;
                aligned_bits += usize::from(dir == entry && along > 0 && jog == 0);
            }
        }
    }

    let summary = CandidateSummary {
        topology: plan.kind.name().to_owned(),
        valid_drc: drc_issues.is_empty(),
        drc_violations: drc_issues.len(),
        blocks,
        macro_blocks,
        channel_blocks,
        crossing_blocks,
        vctl_blocks,
        volume,
        dims,
        fill_density_pct,
        max_bus_delay_gt,
        weighted_hpwl,
        logic_radius,
        logic_density,
        lane_jog,
        aligned_bits,
        channels_used,
        crossings_inserted: pre_crossings_inserted + crossings.len(),
    };

    Ok(EvaluatedCandidate {
        tile: router.tile,
        placements,
        timing: router.timing,
        drc_issues,
        routed_buses: orig_bus_count,
        routed_bits,
        summary,
    })
}

fn assign_channels(
    plan: &CandidatePlacement,
    buses: &[BusNetSpec],
    bus_plans: &mut [BusPlan],
    out_dirs: &[Dir],
    local_west_wires: &[((i32, i32), i32)],
    local_east_wires: &[((i32, i32), i32)],
) {
    let has_mid = plan.mid_z_band.is_some();

    // First assign forced sides (`TwoRowUFold` cross-row -> `Mid`, `HubSouth`/`HubNorth` -> matching side).
    let mut forced: Vec<bool> = vec![false; bus_plans.len()];
    for (idx, bp) in bus_plans.iter_mut().enumerate() {
        let r_from = plan.rows[bp.from_idx];
        let r_to = plan.rows[bp.to_idx];

        if has_mid {
            if r_from != r_to {
                bp.channel = ChannelSide::Mid;
                forced[idx] = true;
                continue;
            }
            if r_from == 0 {
                // North row macro: can use `North` or `Mid`.
                if bp.approach == HubApproach::HubSouth {
                    bp.channel = ChannelSide::Mid;
                    forced[idx] = true;
                } else if bp.approach == HubApproach::HubNorth {
                    bp.channel = ChannelSide::North;
                    forced[idx] = true;
                }
            } else {
                // South row macro: can use `Mid` or `South`.
                if bp.approach == HubApproach::HubNorth {
                    bp.channel = ChannelSide::Mid;
                    forced[idx] = true;
                } else if bp.approach == HubApproach::HubSouth {
                    bp.channel = ChannelSide::South;
                    forced[idx] = true;
                }
            }
        } else {
            match bp.approach {
                HubApproach::HubSouth => {
                    bp.channel = ChannelSide::South;
                    forced[idx] = true;
                }
                HubApproach::HubNorth => {
                    bp.channel = ChannelSide::North;
                    forced[idx] = true;
                }
                _ => {
                    if let Some(&cside) = plan
                        .cavity_forced_side
                        .get(&bp.to_idx)
                        .or_else(|| plan.cavity_forced_side.get(&bp.from_idx))
                    {
                        bp.channel = cside;
                        forced[idx] = true;
                    }
                }
            }
        }
    }

    // Also lock any channel bus whose West-entering or East-exiting column face hosts a
    // locally-routed horizontal wire so its vertical stub exits AWAY from the local wire!
    if !has_mid && (!local_west_wires.is_empty() || !local_east_wires.is_empty()) {
        for (idx, bp) in bus_plans.iter_mut().enumerate() {
            if forced[idx] {
                continue;
            }
            let in_dir = if bp.dst_entry_dir == Dir::West { 1 } else { -1 };
            if in_dir < 0 {
                let col = plan.col_x_span[bp.to_idx];
                for &(lcol, lz) in local_west_wires {
                    if lcol == col && bp.z_in != lz {
                        bp.channel = if bp.z_in < lz {
                            ChannelSide::North
                        } else {
                            ChannelSide::South
                        };
                        forced[idx] = true;
                        break;
                    }
                }
            }
            if forced[idx] {
                continue;
            }
            let od = if out_dirs[idx] == Dir::West { -1 } else { 1 };
            if od > 0 {
                let col = plan.col_x_span[bp.from_idx];
                for &(lcol, lz) in local_east_wires {
                    if lcol == col && bp.z_out != lz {
                        bp.channel = if bp.z_out < lz {
                            ChannelSide::North
                        } else {
                            ChannelSide::South
                        };
                        forced[idx] = true;
                        break;
                    }
                }
            }
        }
    }

    // Also lock any non-fanout output whose column face hosts a horizontal fanout trunk (e.g., `rf.q1`
    // north of `rf.q0`'s trunk): it MUST exit away from the trunk so its vertical stub never crosses it!
    if !has_mid {
        let trunk_faces: Vec<((i32, i32), i32, i32)> = bus_plans
            .iter()
            .enumerate()
            .filter(|(_, bp)| bp.from_fanout_trunk)
            .map(|(i, bp)| {
                let od = if out_dirs[i] == Dir::West { -1 } else { 1 };
                (plan.col_x_span[bp.from_idx], od, bp.z_out)
            })
            .collect();
        for (idx, bp) in bus_plans.iter_mut().enumerate() {
            if forced[idx] || bp.from_fanout_trunk {
                continue;
            }
            let od = if out_dirs[idx] == Dir::West { -1 } else { 1 };
            let col = plan.col_x_span[bp.from_idx];
            for &(t_col, t_od, t_z) in &trunk_faces {
                if t_col == col && t_od == od && bp.z_out != t_z {
                    bp.channel = if bp.z_out < t_z {
                        ChannelSide::North
                    } else {
                        ChannelSide::South
                    };
                    forced[idx] = true;
                    break;
                }
            }
        }
    }

    // Assign remaining unforced buses via greedy conflict-minimizing side selection
    // (placing interleaving intervals on opposite channels to reduce crossings, while putting
    // `AutoCross` buses on the richer channel when appropriate).
    let intervals: Vec<(i32, i32)> = bus_plans
        .iter()
        .map(|bp| (bp.x_out.min(bp.x_in), bp.x_out.max(bp.x_in)))
        .collect();

    let mut assigned = forced.clone();
    let mut order: Vec<usize> = (0..bus_plans.len()).filter(|&i| !forced[i]).collect();
    order.sort_by(|&a, &b| {
        let sa = intervals[a].1 - intervals[a].0;
        let sb = intervals[b].1 - intervals[b].0;
        sb.cmp(&sa).then_with(|| a.cmp(&b))
    });

    for idx in order {
        let (lo, hi) = intervals[idx];
        let mode = buses[bus_plans[idx].bus_idx].mode;
        let choices: Vec<ChannelSide> = if has_mid {
            if plan.rows[bus_plans[idx].from_idx] == 0 {
                vec![ChannelSide::North, ChannelSide::Mid]
            } else {
                vec![ChannelSide::South, ChannelSide::Mid]
            }
        } else {
            vec![ChannelSide::South, ChannelSide::North]
        };

        let mut best_side = choices[0];
        let mut best_cost = i64::MAX;
        for &side in &choices {
            let mut interleaves = 0i64;
            let mut same_count = 0i64;
            for j in 0..bus_plans.len() {
                if !assigned[j] || bus_plans[j].channel != side {
                    continue;
                }
                same_count += 1;
                let (jlo, jhi) = intervals[j];
                let inter = (lo < jlo && jlo < hi && hi < jhi)
                    || (jlo < lo && lo < jhi && jhi < hi);
                if inter {
                    interleaves += 1;
                }
            }
            let cost = if mode == BusRouteMode::AutoCross {
                -same_count
            } else {
                interleaves * 100 + same_count
            };
            if cost < best_cost {
                best_cost = cost;
                best_side = side;
            }
        }
        bus_plans[idx].channel = best_side;
        assigned[idx] = true;
    }

    // Untwist multi-pin corridors: in any macro/column face corridor, a more-northern pin
    // (`z_a < z_b`) MUST NOT go South while a more-southern pin (`z_b`) goes North (that forms
    // an unavoidable X-crossing right across the horizontal pin leads!).
    if !has_mid {
        for _pass in 0..8 {
            let mut changed = false;
            // Collect both input corridors and output corridors.
            let mut corridors: Vec<Vec<(usize, i32)>> = Vec::new();
            let mut in_map: BTreeMap<((i32, i32), i32), Vec<(usize, i32)>> = BTreeMap::new();
            let mut out_map: BTreeMap<((i32, i32), i32), Vec<(usize, i32)>> = BTreeMap::new();
            for (i, bp) in bus_plans.iter().enumerate() {
                let in_dir = if bp.dst_entry_dir == Dir::West { 1 } else { -1 };
                in_map
                    .entry((plan.col_x_span[bp.to_idx], in_dir))
                    .or_default()
                    .push((i, bp.z_in));
                if !bp.from_fanout_trunk {
                    let od = if out_dirs[i] == Dir::West { -1 } else { 1 };
                    out_map
                        .entry((plan.col_x_span[bp.from_idx], od))
                        .or_default()
                        .push((i, bp.z_out));
                }
            }
            corridors.extend(in_map.into_values());
            corridors.extend(out_map.into_values());

            for group in corridors {
                if group.len() < 2 {
                    continue;
                }
                for a_k in 0..group.len() {
                    for b_k in (a_k + 1)..group.len() {
                        let (ia, za) = group[a_k];
                        let (ib, zb) = group[b_k];
                        if za == zb {
                            continue;
                        }
                        let (n_idx, s_idx) = if za < zb { (ia, ib) } else { (ib, ia) };
                        // Twisted iff northern pin goes South while southern pin goes North!
                        if bus_plans[n_idx].channel == ChannelSide::South
                            && bus_plans[s_idx].channel == ChannelSide::North
                        {
                            if !forced[s_idx] {
                                bus_plans[s_idx].channel = ChannelSide::South;
                                changed = true;
                            } else if !forced[n_idx] {
                                bus_plans[n_idx].channel = ChannelSide::North;
                                changed = true;
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
}

/// Classic Left-Edge interval-graph track packing + automatic 3D crossing detection and
/// clearance-verified [`even_odd_bus_cross`] planning.
#[allow(clippy::too_many_arguments)]
fn allocate_tracks_and_crossings(
    plan: &CandidatePlacement,
    buses: &[BusNetSpec],
    bus_plans: &mut [BusPlan],
    board_min_x: i32,
    board_min_z: i32,
    board_max_z: i32,
    used_stub_xs: &mut Vec<i32>,
) -> (usize, Vec<PlannedCrossing>, Option<(usize, usize)>) {
    let mut total_tracks = 0usize;
    let mut all_crossings: Vec<PlannedCrossing> = Vec::new();
    let mut next_north_outer_z = board_min_z - 4;
    let mut next_south_outer_z = board_max_z + 4;
    let mut north_outer_base = board_min_z - 12;
    let mut south_outer_base = board_max_z + 12;
    let mut bypass_x_cursor = board_min_x - 8;
    let mut unresolved: Option<(usize, usize)> = None;

    // Process `North` and `South` first so we know their outermost Z extents before allocating
    // any `TwoRowUFold` `Mid`-cycle perimeter bypasses!
    for side in [ChannelSide::North, ChannelSide::South, ChannelSide::Mid] {
        let mut members: Vec<usize> = (0..bus_plans.len())
            .filter(|&i| {
                bus_plans[i].channel == side
                    && bus_plans[i].bypass_x.is_none()
                    && bus_plans[i].metal_tier == 0
            })
            .collect();
        let m2_members: Vec<usize> = (0..bus_plans.len())
            .filter(|&i| {
                bus_plans[i].channel == side
                    && bus_plans[i].bypass_x.is_none()
                    && bus_plans[i].metal_tier > 0
            })
            .collect();
        if members.is_empty() && m2_members.is_empty() {
            continue;
        }

        // Same-channel `WireOr` horizontal trunk merging (`CompactMultiBankGrid`):
        // If two `WireOr` buses on the same `North`/`South` channel drive the exact same destination
        // `(to_inst, to_port, dst_offset)` and bus `b`'s `x_out` lies strictly inside host `a`'s
        // X-span (with no other bus spanning `b.x_out` on this side), merge `b` directly into `a`'s
        // horizontal trunk via `or_into` — eliminating an entire duplicate 32-bit trunk & crossing!
        if plan.kind.is_compact_grid() && side != ChannelSide::Mid && members.len() >= 2 {
            let mut merged_b: BTreeSet<usize> = BTreeSet::new();
            let snap = members.clone();
            for &b in &snap {
                if merged_b.contains(&b) {
                    continue;
                }
                let bb = &buses[bus_plans[b].bus_idx];
                if bb.mode != BusRouteMode::WireOr || bus_plans[b].from_fanout_trunk {
                    continue;
                }
                let bx = bus_plans[b].x_out;
                // Find the widest/longest host `a` on this side with same destination containing `bx`.
                let host = snap
                    .iter()
                    .copied()
                    .filter(|&a| {
                        if a == b || merged_b.contains(&a) {
                            return false;
                        }
                        let ba = &buses[bus_plans[a].bus_idx];
                        if ba.mode != BusRouteMode::WireOr
                            || ba.to_inst != bb.to_inst
                            || ba.to_port != bb.to_port
                            || ba.dst_offset != bb.dst_offset
                            || bus_plans[a].width < bus_plans[b].width
                            || bus_plans[a].y_base != bus_plans[b].y_base
                        {
                            return false;
                        }
                        let alo = bus_plans[a].x_out.min(bus_plans[a].x_in);
                        let ahi = bus_plans[a].x_out.max(bus_plans[a].x_in);
                        bx >= alo + 6 && bx <= ahi - 6
                    })
                    .max_by_key(|&a| {
                        (bus_plans[a].x_out - bus_plans[a].x_in).abs()
                    });
                if let Some(a) = host {
                    // Ensure no third unrelated member on this side spans `bx` (so `b`'s stub
                    // drops straight into `a`'s horizontal trunk with 0 crossings!).
                    let clear_of_others = snap.iter().all(|&o| {
                        if o == a || o == b || merged_b.contains(&o) {
                            return true;
                        }
                        let olo = bus_plans[o].x_out.min(bus_plans[o].x_in) - 2;
                        let ohi = bus_plans[o].x_out.max(bus_plans[o].x_in) + 2;
                        bx < olo || bx > ohi
                    });
                    if clear_of_others {
                        bus_plans[b].or_trunk_tap = Some(a);
                        merged_b.insert(b);
                    }
                }
            }
            if !merged_b.is_empty() {
                members.retain(|m| !merged_b.contains(m));
            }
        }

        // Order for Left-Edge packing:
        // On heterogeneous-Z boards (`CompactMultiBankGrid`), compute each bus's local macro Z
        // envelope so short/narrow-Z buses pack onto inner tracks strictly inside tall columns'
        // Z shadow, while tall-column-spanning buses (including full-board `AutoCross`) sit on
        // outer tracks! On uniform-height boards, prioritize `AutoCross` onto Track 0.
        let local_z_bound = |m_idx: usize| -> i32 {
            let lo = bus_plans[m_idx].x_out.min(bus_plans[m_idx].x_in) - 4;
            let hi = bus_plans[m_idx].x_out.max(bus_plans[m_idx].x_in) + 4;
            if side == ChannelSide::South {
                let mut mz = bus_plans[m_idx].z_out.max(bus_plans[m_idx].z_in);
                for a in &plan.aabbs {
                    if a.1 .0 >= lo && a.0 .0 <= hi {
                        mz = mz.max(a.1 .2);
                    }
                }
                mz
            } else {
                let mut mz = bus_plans[m_idx].z_out.min(bus_plans[m_idx].z_in);
                for a in &plan.aabbs {
                    if a.1 .0 >= lo && a.0 .0 <= hi {
                        mz = mz.min(a.0 .2);
                    }
                }
                -mz
            }
        };
        let min_local_z = members.iter().map(|&m| local_z_bound(m)).min().unwrap_or(0);
        let mut track_intervals: Vec<Vec<(i32, i32, usize)>> = Vec::new();

        members.sort_by(|&a, &b| {
            let a_lz = local_z_bound(a);
            let b_lz = local_z_bound(b);
            let a_auto = buses[bus_plans[a].bus_idx].mode == BusRouteMode::AutoCross
                && (!plan.kind.is_compact_grid() || a_lz <= min_local_z + 32);
            let b_auto = buses[bus_plans[b].bus_idx].mode == BusRouteMode::AutoCross
                && (!plan.kind.is_compact_grid() || b_lz <= min_local_z + 32);
            let a_lo = bus_plans[a].x_out.min(bus_plans[a].x_in);
            let a_hi = bus_plans[a].x_out.max(bus_plans[a].x_in);
            let b_lo = bus_plans[b].x_out.min(bus_plans[b].x_in);
            let b_hi = bus_plans[b].x_out.max(bus_plans[b].x_in);
            b_auto
                .cmp(&a_auto)
                .then_with(|| {
                    if plan.kind.is_compact_grid() && side != ChannelSide::Mid {
                        (a_lz / 32).cmp(&(b_lz / 32))
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| (a_hi - a_lo).cmp(&(b_hi - b_lo)))
                .then_with(|| a_lo.cmp(&b_lo))
        });

        for &m in &members {
            let lo = bus_plans[m].x_out.min(bus_plans[m].x_in);
            let hi = bus_plans[m].x_out.max(bus_plans[m].x_in);
            let is_auto = buses[bus_plans[m].bus_idx].mode == BusRouteMode::AutoCross;

            let mut placed_t = None;
            if !is_auto {
                for (t, ivs) in track_intervals.iter().enumerate() {
                    let has_auto = ivs.iter().any(|&(_, _, o)| {
                        buses[bus_plans[o].bus_idx].mode == BusRouteMode::AutoCross
                    });
                    if has_auto {
                        continue;
                    }
                    let disjoint = ivs.iter().all(|&(ilo, ihi, _)| hi + 3 <= ilo || ihi + 3 <= lo);
                    if disjoint {
                        placed_t = Some(t);
                        break;
                    }
                }
            }
            let t = match placed_t {
                Some(t) => t,
                None => {
                    track_intervals.push(Vec::new());
                    track_intervals.len() - 1
                }
            };
            track_intervals[t].push((lo, hi, m));
            bus_plans[m].track = t;
        }

        // Iteratively detect crossings on this channel. If any crossing violates `even_odd_bus_cross`
        // geometric spacing (`|cx - endpoint| < 14` or two crossings on the same X-bus within `< 26`),
        // reorder the conflicting pair's tracks cleanly; if `Mid` hits a true 2-cycle, cleanly
        // divert one conflicting bus onto a collision-free West perimeter bypass!
        let mut side_crossings: Vec<PlannedCrossing>;
        let mut guard = 0usize;
        loop {
            guard += 1;
            let (raw_crossings, conflict) =
                detect_channel_crossings(side, plan, &members, bus_plans);
            if let Some((a_bus, b_bus, move_a_higher)) = conflict {
                if guard <= members.len() * 4 {
                    let tb = bus_plans[b_bus].track;
                    if move_a_higher {
                        for &m in &members {
                            if m != a_bus && bus_plans[m].track > tb {
                                bus_plans[m].track += 1;
                            }
                        }
                        bus_plans[a_bus].track = tb + 1;
                    } else {
                        for &m in &members {
                            if m != a_bus && bus_plans[m].track >= tb {
                                bus_plans[m].track += 1;
                            }
                        }
                        bus_plans[a_bus].track = tb;
                    }
                    continue;
                }
                // Unresolvable 2-cycle in `North` / `South`: expand `a_bus`'s outer free stub
                // outward past `b_bus`'s conflicting stub (`±16` blocks!) so `even_odd_bus_cross`
                // has exact `>= 15`-block endpoint clearance!
                if side != ChannelSide::Mid {
                    let a_lo = bus_plans[a_bus].x_out.min(bus_plans[a_bus].x_in);
                    let a_hi = bus_plans[a_bus].x_out.max(bus_plans[a_bus].x_in);
                    // Find whichever stub of `b_bus` sits inside `[a_lo, a_hi]`.
                    let cx = [bus_plans[b_bus].x_out, bus_plans[b_bus].x_in]
                        .into_iter()
                        .find(|&x| x >= a_lo && x <= a_hi)
                        .unwrap_or(bus_plans[b_bus].x_in);
                    let board_max_x = plan.aabbs.iter().map(|a| a.1 .0).max().unwrap_or(0);
                    let mut expanded = false;
                    if cx - a_lo < 14 && a_lo <= board_min_x {
                        // Left stub of `a_bus` is on the open West edge -> push it west to `cx - 16`!
                        let mut nx = cx - 16;
                        while used_stub_xs.iter().any(|&u| (u - nx).abs() < 3) {
                            nx -= 1;
                        }
                        used_stub_xs.push(nx);
                        if bus_plans[a_bus].x_in == a_lo && bus_plans[a_bus].approach == HubApproach::Direct {
                            bus_plans[a_bus].x_in = nx;
                            expanded = true;
                        } else if bus_plans[a_bus].x_out == a_lo && !bus_plans[a_bus].from_fanout_trunk {
                            bus_plans[a_bus].x_out = nx;
                            expanded = true;
                        }
                    } else if a_hi - cx < 14 && a_hi >= board_max_x {
                        // Right stub of `a_bus` is on the open East edge -> push it east to `cx + 16`!
                        let mut nx = cx + 16;
                        while used_stub_xs.iter().any(|&u| (u - nx).abs() < 3) {
                            nx += 1;
                        }
                        used_stub_xs.push(nx);
                        if bus_plans[a_bus].x_out == a_hi && !bus_plans[a_bus].from_fanout_trunk {
                            bus_plans[a_bus].x_out = nx;
                            expanded = true;
                        } else if bus_plans[a_bus].x_in == a_hi && bus_plans[a_bus].approach == HubApproach::Direct {
                            bus_plans[a_bus].x_in = nx;
                            expanded = true;
                        }
                    }
                    if expanded {
                        guard = 0;
                        continue;
                    }
                }
                // Unresolvable 2-cycle in `Mid`: if cross-row, divert `a_bus` cleanly around the
                // West perimeter; if same-row, signal caller to move it to `North`/`South`!
                if side == ChannelSide::Mid {
                    let from_row = plan.rows[bus_plans[a_bus].from_idx];
                    let to_row = plan.rows[bus_plans[a_bus].to_idx];
                    if from_row != to_row {
                        let mut to_divert = vec![a_bus];
                        let mut q_idx = 0;
                        while q_idx < to_divert.len() {
                            let cur = to_divert[q_idx];
                            q_idx += 1;
                            let c_ti = bus_plans[cur].to_idx;
                            let c_trow = plan.rows[c_ti];
                            let c_zin = bus_plans[cur].z_in;
                            let c_dir = bus_plans[cur].dst_entry_dir;
                            for &m in &members {
                                if to_divert.contains(&m) {
                                    continue;
                                }
                                let mf = plan.rows[bus_plans[m].from_idx];
                                let mt = plan.rows[bus_plans[m].to_idx];
                                if mf != mt
                                    && bus_plans[m].to_idx == c_ti
                                    && bus_plans[m].dst_entry_dir == c_dir
                                    && ((c_trow == 1 && bus_plans[m].z_in > c_zin)
                                        || (c_trow == 0 && bus_plans[m].z_in < c_zin))
                                {
                                    to_divert.push(m);
                                }
                            }
                        }
                        for db in to_divert {
                            let d_fr = plan.rows[bus_plans[db].from_idx];
                            let d_tr = plan.rows[bus_plans[db].to_idx];
                            while used_stub_xs.iter().any(|&u| (u - bypass_x_cursor).abs() < 3) {
                                bypass_x_cursor -= 1;
                            }
                            let x_bp = bypass_x_cursor;
                            used_stub_xs.push(x_bp);
                            bypass_x_cursor -= 4;
                            let z_n = next_north_outer_z;
                            next_north_outer_z -= 3;
                            let z_s = next_south_outer_z;
                            next_south_outer_z += 3;
                            let z_from = if d_fr == 0 { z_n } else { z_s };
                            let z_to = if d_tr == 0 { z_n } else { z_s };
                            bus_plans[db].bypass_x = Some((x_bp, z_from, z_to));
                            total_tracks += 1;
                            members.retain(|&m| m != db);
                        }
                        guard = 0;
                        continue;
                    }
                }
                if unresolved.is_none() {
                    unresolved = Some((a_bus, b_bus));
                }
                if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
                    eprintln!(
                        "  [VCG unresolved] {:?} side={:?} a={} ([{},{}],t={}) vs b={} ([{},{}],t={})",
                        plan.kind,
                        side,
                        buses[bus_plans[a_bus].bus_idx].name,
                        bus_plans[a_bus].x_out,
                        bus_plans[a_bus].x_in,
                        bus_plans[a_bus].track,
                        buses[bus_plans[b_bus].bus_idx].name,
                        bus_plans[b_bus].x_out,
                        bus_plans[b_bus].x_in,
                        bus_plans[b_bus].track,
                    );
                }
            }
            side_crossings = raw_crossings;
            break;
        }

        // Pack any Metal-2+ (`metal_tier >= 1`) buses on `North` / `South` into strictly
        // crossing-free elevated Y-tiers sized to ACTUAL bus heights (no fixed 68*tier bloat!),
        // and isolate the Via Zone shift only to M1 tracks that overlap M2 ramps!
        let mut m2_ramp_boxes: Vec<(i32, i32, i32)> = Vec::new(); // (x_lo, x_hi, ramp_depth)
        let mut max_via_depth = 0i32;
        if !m2_members.is_empty() && side != ChannelSide::Mid {
            let m1_top_y = members
                .iter()
                .map(|&m| {
                    let y0 = bus_plans[m].start_pts[0].1.max(bus_plans[m].dst_pts[0].1);
                    y0 + 2 * (bus_plans[m].width.saturating_sub(1) as i32)
                })
                .max()
                .unwrap_or(0);
            // Sort M2 buses by ascending interval span so nested intervals pack on inner tracks
            // of the same tier with 0 crossings; any interleaving M2 bus cleanly bumps `tier += 1`.
            let mut m2_sorted = m2_members.clone();
            m2_sorted.sort_by_key(|&i| {
                let lo = bus_plans[i].x_out.min(bus_plans[i].x_in);
                let hi = bus_plans[i].x_out.max(bus_plans[i].x_in);
                (hi - lo, lo, i)
            });
            // Per tier: list of tracks, each track = Vec<(lo, hi, bp_idx)>
            let mut tier_tracks: Vec<Vec<Vec<(i32, i32, usize)>>> = Vec::new();
            let mut m2_track_of: BTreeMap<usize, usize> = BTreeMap::new();
            for &m in &m2_sorted {
                let lo = bus_plans[m].x_out.min(bus_plans[m].x_in);
                let hi = bus_plans[m].x_out.max(bus_plans[m].x_in);
                let mut placed = false;
                for (t_idx, tracks) in tier_tracks.iter_mut().enumerate() {
                    let mut chosen_tr = None;
                    for tr in 0..=tracks.len() {
                        let crosses_below = (0..tr).any(|btr| {
                            tracks[btr]
                                .iter()
                                .any(|&(ilo, ihi, _)| (lo >= ilo && lo <= ihi) || (hi >= ilo && hi <= ihi))
                        });
                        if crosses_below {
                            continue;
                        }
                        if tr < tracks.len() {
                            let disjoint = tracks[tr]
                                .iter()
                                .all(|&(ilo, ihi, _)| hi + 3 <= ilo || ihi + 3 <= lo);
                            let crossed_by_above = ((tr + 1)..tracks.len()).any(|atr| {
                                tracks[atr].iter().any(|&(alo, ahi, _)| {
                                    (alo >= lo && alo <= hi) || (ahi >= lo && ahi <= hi)
                                })
                            });
                            if disjoint && !crossed_by_above {
                                chosen_tr = Some(tr);
                                break;
                            }
                        } else {
                            chosen_tr = Some(tr);
                            break;
                        }
                    }
                    if let Some(tr) = chosen_tr {
                        if tr == tracks.len() {
                            tracks.push(Vec::new());
                        }
                        tracks[tr].push((lo, hi, m));
                        bus_plans[m].metal_tier = t_idx + 1;
                        m2_track_of.insert(m, tr);
                        placed = true;
                        break;
                    }
                }
                if !placed {
                    tier_tracks.push(vec![vec![(lo, hi, m)]]);
                    bus_plans[m].metal_tier = tier_tracks.len();
                    m2_track_of.insert(m, 0);
                }
            }

            // Compute exact tight base Y elevation for each M2 tier from actual bus heights!
            let mut tier_y_base: Vec<i32> = Vec::with_capacity(tier_tracks.len());
            let mut cur_y = m1_top_y + 4;
            for tracks in &tier_tracks {
                // Ensure cur_y is strictly above every member's endpoints (`y_s0`, `y_d0`).
                let mut tier_max_ep_y = cur_y;
                let mut tier_max_w = 1usize;
                for tr in tracks {
                    for &(_, _, m) in tr {
                        let y_ep = bus_plans[m].start_pts[0].1.max(bus_plans[m].dst_pts[0].1);
                        tier_max_ep_y = tier_max_ep_y.max(y_ep + 4);
                        tier_max_w = tier_max_w.max(bus_plans[m].width);
                    }
                }
                let y_elev = cur_y.max(tier_max_ep_y);
                tier_y_base.push(y_elev);
                cur_y = y_elev + 2 * (tier_max_w.saturating_sub(1) as i32) + 4;
            }

            // Pick collision-free odd-bit via columns (`x + 2` or `x - 2`) for every M2 endpoint.
            let mut via_xs: Vec<i32> = bus_plans
                .iter()
                .flat_map(|bp| [bp.x_out, bp.x_in])
                .collect();
            let pick_odd = |x: i32, used: &mut Vec<i32>| -> i32 {
                for cand in [x + 2, x - 2] {
                    if used.iter().all(|&u| u == x || (u - cand).abs() >= 2) {
                        used.push(cand);
                        return cand;
                    }
                }
                used.push(x + 2);
                x + 2
            };
            let z_via_start = if side == ChannelSide::South {
                board_max_z + 4
            } else {
                board_min_z - 4
            };
            let sgn = if side == ChannelSide::South { 1 } else { -1 };
            for &m in &m2_sorted {
                let xo_odd = pick_odd(bus_plans[m].x_out, &mut via_xs);
                let xi_odd = pick_odd(bus_plans[m].x_in, &mut via_xs);
                let tr = m2_track_of[&m];
                let y_elev = tier_y_base[bus_plans[m].metal_tier - 1];
                let y_s0 = bus_plans[m].start_pts[0].1;
                let y_d0 = bus_plans[m].dst_pts[0].1;
                let d_out = m2_ramp_len((y_elev - y_s0).max(2));
                let d_in = m2_ramp_len((y_elev - y_d0).max(2));
                let my_depth = d_out.max(d_in) + 4;
                max_via_depth = max_via_depth.max(my_depth);
                m2_ramp_boxes.push((
                    bus_plans[m].x_out.min(xo_odd) - 2,
                    bus_plans[m].x_out.max(xo_odd) + 2,
                    d_out + 4,
                ));
                m2_ramp_boxes.push((
                    bus_plans[m].x_in.min(xi_odd) - 2,
                    bus_plans[m].x_in.max(xi_odd) + 2,
                    d_in + 4,
                ));
                bus_plans[m].m2_y_elev = y_elev;
                bus_plans[m].m2_via = Some((z_via_start, xo_odd, xi_odd));
                bus_plans[m].z_lane = z_via_start + sgn * (my_depth + 4 + 3 * tr as i32);
            }
            // Keep ALL M2 tracks on this side strictly outside `max_via_depth` so no higher
            // tier's ramp ever passes through a lower tier's horizontal `z_lane`!
            for (t_idx, tracks) in tier_tracks.iter().enumerate() {
                let _ = t_idx;
                for (tr, ivs) in tracks.iter().enumerate() {
                    for &(_, _, m) in ivs {
                        bus_plans[m].z_lane = z_via_start + sgn * (max_via_depth + 4 + 3 * tr as i32);
                    }
                }
            }
            total_tracks += tier_tracks.iter().map(|t| t.len()).sum::<usize>();
        }

        if members.is_empty() {
            if side == ChannelSide::South && max_via_depth > 0 {
                let max_m2_z = m2_members
                    .iter()
                    .map(|&m| bus_plans[m].z_lane)
                    .max()
                    .unwrap_or(board_max_z + max_via_depth + 4);
                next_south_outer_z = max_m2_z + 12;
                south_outer_base = next_south_outer_z;
            } else if side == ChannelSide::North && max_via_depth > 0 {
                let min_m2_z = m2_members
                    .iter()
                    .map(|&m| bus_plans[m].z_lane)
                    .min()
                    .unwrap_or(board_min_z - max_via_depth - 4);
                next_north_outer_z = min_m2_z - 12;
                north_outer_base = next_north_outer_z;
            }
            continue;
        }

        // Compact track indices in case demotions left empty tracks.
        let used_t: Vec<usize> = {
            let mut s = BTreeSet::new();
            for &m in &members {
                s.insert(bus_plans[m].track);
            }
            s.into_iter().collect()
        };
        let remap: BTreeMap<usize, usize> = used_t
            .iter()
            .enumerate()
            .map(|(new_t, &old_t)| (old_t, new_t))
            .collect();
        for &m in &members {
            bus_plans[m].track = remap[&bus_plans[m].track];
        }
        let n_tracks = used_t.len();
        total_tracks += n_tracks;

        let mut track_has_cross = vec![false; n_tracks];
        for cr in &side_crossings {
            track_has_cross[bus_plans[cr.x_bus].track] = true;
        }

        // Compute per-track localized M2 ramp clearance: only push track `t` past an M2 ramp
        // if an interval on track `t` (or any outer track crossing it) overlaps that ramp's X box!
        let mut track_via_depth = vec![0i32; n_tracks];
        if !m2_ramp_boxes.is_empty() {
            for &m in &members {
                let t = bus_plans[m].track;
                let lo = bus_plans[m].x_out.min(bus_plans[m].x_in) - 2;
                let hi = bus_plans[m].x_out.max(bus_plans[m].x_in) + 2;
                for &(rlo, rhi, rdepth) in &m2_ramp_boxes {
                    if hi >= rlo && lo <= rhi {
                        track_via_depth[t] = track_via_depth[t].max(rdepth);
                    }
                }
            }
            // Preserve monotonic track ordering (`track_z[0] < track_z[1] < ...`).
            for t in 1..n_tracks {
                track_via_depth[t] = track_via_depth[t].max(track_via_depth[t - 1]);
            }
        }

        // Assign exact physical Z coordinates for every M1 track in this channel,
        // using per-track local macro Z bounds on `CompactMultiBankGrid` so East-of-ROM tracks
        // tuck tightly inside taller columns' Z envelope instead of jumping past global `board_min/max_z`!
        let mut track_local_base = vec![
            if side == ChannelSide::South {
                board_max_z
            } else {
                board_min_z
            };
            n_tracks
        ];
        if plan.kind.is_compact_grid() && side != ChannelSide::Mid {
            for t in 0..n_tracks {
                let mut bound = if side == ChannelSide::South {
                    i32::MIN
                } else {
                    i32::MAX
                };
                for &m in &members {
                    if bus_plans[m].track != t {
                        continue;
                    }
                    let lo = bus_plans[m].x_out.min(bus_plans[m].x_in) - 4;
                    let hi = bus_plans[m].x_out.max(bus_plans[m].x_in) + 4;
                    if side == ChannelSide::South {
                        bound = bound.max(bus_plans[m].z_out.max(bus_plans[m].z_in));
                        for a in &plan.aabbs {
                            if a.1 .0 >= lo && a.0 .0 <= hi {
                                bound = bound.max(a.1 .2);
                            }
                        }
                    } else {
                        bound = bound.min(bus_plans[m].z_out.min(bus_plans[m].z_in));
                        for a in &plan.aabbs {
                            if a.1 .0 >= lo && a.0 .0 <= hi {
                                bound = bound.min(a.0 .2);
                            }
                        }
                    }
                }
                if bound != i32::MIN && bound != i32::MAX {
                    track_local_base[t] = bound;
                }
            }
            for t in 1..n_tracks {
                if side == ChannelSide::South {
                    track_local_base[t] = track_local_base[t].max(track_local_base[t - 1]);
                } else {
                    track_local_base[t] = track_local_base[t].min(track_local_base[t - 1]);
                }
            }
        }
        let mut track_z = vec![0i32; n_tracks];
        match side {
            ChannelSide::South => {
                let mut cur_z = track_local_base[0] + 4;
                for t in 0..n_tracks {
                    let base = if track_via_depth[t] > 0 {
                        board_max_z + track_via_depth[t]
                    } else {
                        track_local_base[t]
                    };
                    cur_z = cur_z.max(base + 4);
                    if track_has_cross[t] {
                        if t > 0 {
                            cur_z += 6;
                        }
                        cur_z = cur_z.max(base + 9);
                    }
                    track_z[t] = cur_z;
                    cur_z += if track_has_cross[t] { 11 } else { 3 };
                }
                let max_m2_z = m2_members
                    .iter()
                    .map(|&m| bus_plans[m].z_lane)
                    .max()
                    .unwrap_or(cur_z);
                next_south_outer_z = cur_z.max(max_m2_z) + 12;
                south_outer_base = next_south_outer_z;
            }
            ChannelSide::North => {
                let mut cur_z = track_local_base[0] - 4;
                for t in 0..n_tracks {
                    let base = if track_via_depth[t] > 0 {
                        board_min_z - track_via_depth[t]
                    } else {
                        track_local_base[t]
                    };
                    cur_z = cur_z.min(base - 4);
                    if track_has_cross[t] {
                        if t > 0 {
                            cur_z -= 6;
                        }
                        cur_z = cur_z.min(base - 9);
                    }
                    track_z[t] = cur_z;
                    cur_z -= if track_has_cross[t] { 11 } else { 3 };
                }
                let min_m2_z = m2_members
                    .iter()
                    .map(|&m| bus_plans[m].z_lane)
                    .min()
                    .unwrap_or(cur_z);
                next_north_outer_z = cur_z.min(min_m2_z) - 12;
                north_outer_base = next_north_outer_z;
            }
            ChannelSide::Mid => {
                let (mid_lo, mid_hi) = plan.mid_z_band.unwrap_or((-20, 20));
                let mut cur_z = mid_lo + 4;
                for t in 0..n_tracks {
                    if track_has_cross[t] {
                        cur_z = cur_z.max(mid_lo + 11);
                        if t > 0 {
                            cur_z += 9;
                        }
                    }
                    track_z[t] = cur_z;
                    cur_z += if track_has_cross[t] { 13 } else { 3 };
                }
                // Guard against `Mid` tracks overflowing into Row 1 (`z >= mid_hi`):
                // divert any track whose Z exceeds `mid_hi - 4` cleanly to West perimeter bypass!
                let mut overflowed = false;
                for &m in &members {
                    let tz = track_z[bus_plans[m].track];
                    let pad = if track_has_cross[bus_plans[m].track] { 11 } else { 4 };
                    if tz > mid_hi - pad {
                        let from_row = plan.rows[bus_plans[m].from_idx];
                        let to_row = plan.rows[bus_plans[m].to_idx];
                        if from_row != to_row {
                            while used_stub_xs.iter().any(|&u| (u - bypass_x_cursor).abs() < 3) {
                                bypass_x_cursor -= 1;
                            }
                            let x_bp = bypass_x_cursor;
                            used_stub_xs.push(x_bp);
                            bypass_x_cursor -= 4;
                            let z_n = next_north_outer_z;
                            next_north_outer_z -= 3;
                            let z_s = next_south_outer_z;
                            next_south_outer_z += 3;
                            let z_from = if from_row == 0 { z_n } else { z_s };
                            let z_to = if to_row == 0 { z_n } else { z_s };
                            bus_plans[m].bypass_x = Some((x_bp, z_from, z_to));
                            overflowed = true;
                        } else if unresolved.is_none() {
                            unresolved = Some((m, m));
                        }
                    }
                }
                if overflowed {
                    side_crossings.retain(|cr| {
                        bus_plans[cr.x_bus].bypass_x.is_none()
                            && bus_plans[cr.z_bus].bypass_x.is_none()
                    });
                }
            }
        }

        for &m in &members {
            bus_plans[m].z_lane = track_z[bus_plans[m].track];
        }
        for cr in &mut side_crossings {
            cr.cz = track_z[bus_plans[cr.x_bus].track];
        }
        all_crossings.extend(side_crossings);
    }

    // Re-assign all `Mid`-diverted `bypass_x` coordinates concentrically (innermost North Z = smallest
    // North anchor X, matching innermost West X!) so multiple bypassed buses NEVER cross each other's stubs!
    let mut bypassed: Vec<usize> = (0..bus_plans.len())
        .filter(|&i| bus_plans[i].bypass_x.is_some())
        .collect();
    if !bypassed.is_empty() {
        // Re-order `x_in` among bypassed direct-approach siblings sharing `(to_idx, dst_entry_dir)`
        // to match their flipped stub direction (Row 1 bypassed goes South -> largest `z_in` innermost;
        // Row 0 bypassed goes North -> smallest `z_in` innermost).
        let mut by_face: BTreeMap<(usize, u8), Vec<usize>> = BTreeMap::new();
        for &i in &bypassed {
            if bus_plans[i].approach == HubApproach::Direct {
                let dk = if bus_plans[i].dst_entry_dir == Dir::West { 1 } else { 0 };
                by_face.entry((bus_plans[i].to_idx, dk)).or_default().push(i);
            }
        }
        for ((ti, dk), mut grp) in by_face {
            if grp.len() < 2 {
                continue;
            }
            let mut xs: Vec<i32> = grp.iter().map(|&i| bus_plans[i].x_in).collect();
            xs.sort_unstable();
            if dk == 0 {
                // West-entering (`Dir::East`): largest X is innermost.
                xs.reverse();
            }
            if plan.rows[ti] == 1 {
                // Going South: largest `z_in` is innermost.
                grp.sort_by(|&a, &b| bus_plans[b].z_in.cmp(&bus_plans[a].z_in));
            } else {
                // Going North: smallest `z_in` is innermost.
                grp.sort_by(|&a, &b| bus_plans[a].z_in.cmp(&bus_plans[b].z_in));
            }
            for (k, &i) in grp.iter().enumerate() {
                bus_plans[i].x_in = xs[k];
            }
        }
        let north_x = |bp: &BusPlan| -> i32 {
            let r_from = plan.rows[bp.from_idx];
            let r_to = plan.rows[bp.to_idx];
            if r_from == 0 && r_to == 0 {
                bp.x_out.max(bp.x_in)
            } else if r_from == 0 {
                bp.x_out
            } else {
                bp.x_in
            }
        };
        // Sort `bypassed` by `north_x`, and partition into a West-perimeter LIS (monotonically
        // non-decreasing `south_x` -> 0 crossings on BOTH North and South!) plus East-perimeter
        // bypasses for any remaining inverted buses!
        let south_x = |bp: &BusPlan| -> i32 {
            let r_from = plan.rows[bp.from_idx];
            let r_to = plan.rows[bp.to_idx];
            if r_from == 1 && r_to == 1 {
                bp.x_out.max(bp.x_in)
            } else if r_from == 1 {
                bp.x_out
            } else {
                bp.x_in
            }
        };
        bypassed.sort_by_key(|&i| north_x(&bus_plans[i]));
        let mut west_bp: Vec<usize> = Vec::new();
        let mut east_bp: Vec<usize> = Vec::new();
        let mut last_sx = i32::MIN;
        for &i in &bypassed {
            let sx = south_x(&bus_plans[i]);
            if sx >= last_sx {
                west_bp.push(i);
                last_sx = sx;
            } else {
                east_bp.push(i);
            }
        }
        let mut x_pool: Vec<i32> = bypassed
            .iter()
            .map(|&i| bus_plans[i].bypass_x.unwrap().0)
            .collect();
        // Sort `x_pool` descending (eastmost / closest to board first -> matches innermost North Z!).
        x_pool.sort_unstable_by(|a, b| b.cmp(a));
        let mut z_n_cur = north_outer_base;
        let mut z_s_cur = south_outer_base;
        for (k, &i) in west_bp.iter().enumerate() {
            let x_bp = x_pool[k];
            let z_n = z_n_cur;
            z_n_cur -= 3;
            let z_s = z_s_cur;
            z_s_cur += 3;
            let r_from = plan.rows[bus_plans[i].from_idx];
            let r_to = plan.rows[bus_plans[i].to_idx];
            let z_from = if r_from == 0 { z_n } else { z_s };
            let z_to = if r_to == 0 { z_n } else { z_s };
            bus_plans[i].bypass_x = Some((x_bp, z_from, z_to));
        }
        if !east_bp.is_empty() {
            let board_max_x = plan.aabbs.iter().map(|a| a.1 .0).max().unwrap_or(0);
            let mut east_x_cur = board_max_x + 12;
            east_bp.sort_by_key(|&i| std::cmp::Reverse(north_x(&bus_plans[i])));
            for &i in &east_bp {
                while used_stub_xs.iter().any(|&u| (u - east_x_cur).abs() < 3) {
                    east_x_cur += 1;
                }
                let x_bp = east_x_cur;
                used_stub_xs.push(x_bp);
                east_x_cur += 4;
                let z_n = z_n_cur;
                z_n_cur -= 3;
                let z_s = z_s_cur;
                z_s_cur += 3;
                let r_from = plan.rows[bus_plans[i].from_idx];
                let r_to = plan.rows[bus_plans[i].to_idx];
                let z_from = if r_from == 0 { z_n } else { z_s };
                let z_to = if r_to == 0 { z_n } else { z_s };
                bus_plans[i].bypass_x = Some((x_bp, z_from, z_to));
            }
        }
        // Guard against any bypassed bus's Row-0 / Row-1 vertical stub colliding with a `North`
        // or `South` M1 horizontal track: mark the colliding M1 bus unresolved so the caller
        // elevates it cleanly to Metal-2!
        if unresolved.is_none() {
            'bp_chk: for &i in &bypassed {
                let r_from = plan.rows[bus_plans[i].from_idx];
                let r_to = plan.rows[bus_plans[i].to_idx];
                let x_r0 = if r_from == 0 {
                    Some(bus_plans[i].x_out)
                } else if r_to == 0 {
                    Some(bus_plans[i].x_in)
                } else {
                    None
                };
                let x_r1 = if r_from == 1 {
                    Some(bus_plans[i].x_out)
                } else if r_to == 1 {
                    Some(bus_plans[i].x_in)
                } else {
                    None
                };
                for (j, other) in bus_plans.iter().enumerate() {
                    if other.metal_tier > 0 || other.bypass_x.is_some() {
                        continue;
                    }
                    let lo = other.x_out.min(other.x_in) - 2;
                    let hi = other.x_out.max(other.x_in) + 2;
                    if other.channel == ChannelSide::North && x_r0.is_some_and(|x| x >= lo && x <= hi)
                    {
                        unresolved = Some((j, j));
                        break 'bp_chk;
                    }
                    if other.channel == ChannelSide::South && x_r1.is_some_and(|x| x >= lo && x <= hi)
                    {
                        unresolved = Some((j, j));
                        break 'bp_chk;
                    }
                }
            }
        }
    }

    (total_tracks, all_crossings, unresolved)
}

/// Detect all `(x_bus, z_bus_stub)` orthogonal intersections inside one channel and check
/// whether every intersection satisfies the `even_odd_bus_cross` 26-block X clearance invariant.
///
/// Returns `(planned_crossings, Option<(a_bus, b_bus, move_a_higher)>)`.
fn detect_channel_crossings(
    side: ChannelSide,
    plan: &CandidatePlacement,
    members: &[usize],
    bus_plans: &[BusPlan],
) -> (Vec<PlannedCrossing>, Option<(usize, usize, bool)>) {
    let mut crossings = Vec::new();
    let mut per_x_bus: BTreeMap<usize, Vec<(i32, usize)>> = BTreeMap::new();

    for &a in members {
        let ta = bus_plans[a].track;
        let a_lo = bus_plans[a].x_out.min(bus_plans[a].x_in);
        let a_hi = bus_plans[a].x_out.max(bus_plans[a].x_in);
        let x_dir = if bus_plans[a].x_in >= bus_plans[a].x_out {
            1
        } else {
            -1
        };

        for &b in members {
            if a == b {
                continue;
            }
            let tb = bus_plans[b].track;

            // Check both stubs of `b`: `out` stub (at `x_out`) and `in` stub (at `x_in`).
            for (is_out, cx, macro_idx) in [
                (true, bus_plans[b].x_out, bus_plans[b].from_idx),
                (false, bus_plans[b].x_in, bus_plans[b].to_idx),
            ] {
                if cx < a_lo || cx > a_hi {
                    continue;
                }
                // Does stub of `b` cross track `ta` on its way between `macro_idx` and `tb`?
                let (crosses, move_a_higher_to_avoid) = match side {
                    ChannelSide::South | ChannelSide::North => (tb > ta, true),
                    ChannelSide::Mid => {
                        let row = plan.rows[macro_idx];
                        if row == 0 {
                            // Stub enters Mid from the NORTH (track 0 side) going down to `tb`.
                            // Moving `a` HIGHER (`ta > tb`) gets `a` out of this stub's path!
                            (ta < tb, true)
                        } else {
                            // Stub enters Mid from the SOUTH (high track side) going up to `tb`.
                            // Moving `a` LOWER (`ta < tb`) gets `a` out of this stub's path!
                            (ta > tb, false)
                        }
                    }
                };
                if !crosses {
                    continue;
                }

                // Check Y-range overlap (and skip crossing if buses don't overlap in Y).
                let a_y0 = bus_plans[a].y_base;
                let a_y1 = a_y0 + 2 * (bus_plans[a].width as i32 - 1);
                let b_y0 = bus_plans[b].y_base;
                let b_y1 = b_y0 + 2 * (bus_plans[b].width as i32 - 1);
                if a_y1 < b_y0 || b_y1 < a_y0 {
                    continue;
                }

                // Check `even_odd_bus_cross` clearance:
                // - Needs `>= 14` blocks on BOTH sides of `cx` inside `[a_lo, a_hi]`
                // - Needs `y_base` aligned (`a_y0 == b_y0`) and `dy == 0` on both buses
                // - Needs `>= 26` blocks from any other crossing on the same X-bus `a`.
                let fits_ends = cx >= a_lo + 14 && cx <= a_hi - 14;
                let aligned_y = a_y0 == b_y0 && bus_plans[a].dy == 0 && bus_plans[b].dy == 0;
                let conflict_peer = per_x_bus
                    .get(&a)
                    .and_then(|xs| xs.iter().find(|&&(ox, _)| (ox - cx).abs() < 26).map(|&(_, pb)| pb));

                if !(fits_ends && aligned_y) {
                    return (Vec::new(), Some((a, b, move_a_higher_to_avoid)));
                }
                if let Some(pb) = conflict_peer {
                    // Resolve crossing-spacing `< 26` by moving `a` just past whichever of `{b, pb}`
                    // sits on the CLOSER track (minimum displacement -> keeps inner-Z tracks tucked
                    // strictly inside outer tall-column tracks!).
                    let target_b = if move_a_higher_to_avoid {
                        if bus_plans[pb].track < bus_plans[b].track { pb } else { b }
                    } else if bus_plans[pb].track > bus_plans[b].track {
                        pb
                    } else {
                        b
                    };
                    return (Vec::new(), Some((a, target_b, move_a_higher_to_avoid)));
                }

                // Determine Z travel direction of `b`'s stub across `ta`.
                let z_dir = match side {
                    ChannelSide::South => {
                        if is_out {
                            1
                        } else {
                            -1
                        }
                    }
                    ChannelSide::North => {
                        if is_out {
                            -1
                        } else {
                            1
                        }
                    }
                    ChannelSide::Mid => {
                        let row = plan.rows[macro_idx];
                        // Row 0 -> Mid travels +Z (out) or -Z (in); Row 1 -> Mid travels -Z (out) or +Z (in).
                        let from_north_to_mid = row == 0;
                        match (from_north_to_mid, is_out) {
                            (true, true) | (false, false) => 1,
                            (true, false) | (false, true) => -1,
                        }
                    }
                };

                per_x_bus.entry(a).or_default().push((cx, b));
                crossings.push(PlannedCrossing {
                    x_bus: a,
                    z_bus: b,
                    z_is_out_stub: is_out,
                    cx,
                    cz: 0, // filled once physical track Z coordinates are assigned
                    y_base: a_y0,
                    x_width: bus_plans[a].width,
                    z_width: bus_plans[b].width,
                    x_dir,
                    z_dir,
                });
            }
        }
    }

    (crossings, None)
}

/// Place a split-height [`even_odd_bus_cross`] oriented to arbitrary `(x_dir, z_dir)`
/// centered at `(cx, y_base, cz)` and merge it cleanly into `router`.
///
/// Only the overlapping `min(x_width, z_width)` bits pay for the 3D even/odd bridge; any
/// remaining upper bits of the taller bus pass straight through cleanly above the bridge!
#[allow(clippy::too_many_arguments)]
fn place_oriented_bus_cross(
    router: &mut BoardRouter,
    ortho_prefix: &str,
    cross_prefix: &str,
    cx: i32,
    y_base: i32,
    cz: i32,
    x_width: usize,
    z_width: usize,
    x_dir: i32,
    z_dir: i32,
) -> Result<(Vec<Point>, Vec<Point>, Vec<Point>, Vec<Point>), HdlError> {
    let overlap = x_width.min(z_width);
    let mut tmp = BoardRouter::new();
    let ep = even_odd_bus_cross(
        &mut tmp,
        ortho_prefix,
        cross_prefix,
        0,
        y_base,
        0,
        overlap,
        BusPitch::Packed2,
    )?;

    let mut cross_in = ep.cross_in;
    let mut cross_out = ep.cross_out;
    let mut ortho_in = ep.ortho_in;
    let mut ortho_out = ep.ortho_out;

    // Straight-through upper bits for the taller bus (if `x_width != z_width`).
    // For the very first bit above `overlap` (`bit == overlap`), avoid the `+2` hop apex of
    // `bit == overlap - 1`:
    // - If Z-bus is taller: jog bit `overlap` onto the clear opposite parity lane (`xa = -3` if
    //   `overlap - 1` is odd, `+3` if even); bits `>= overlap + 1` run straight at `x = 0`.
    // - If X-bus is taller: if `overlap - 1` is even (hop at `z = 0`), run bit `overlap` flat at
    //   `z = 2`; otherwise run straight flat at `z = 0`. Bits `>= overlap + 1` run straight at `z = 0`.
    let put_d = |r: &mut BoardRouter, p: Point, lbl: &str| -> Result<(), HdlError> {
        r.on_auto(p, DUST)?;
        r.tile.build.labels.insert(p, lbl.to_owned());
        Ok(())
    };

    if z_width > overlap {
        for bit in overlap..z_width {
            let y = y_base + 2 * bit as i32;
            let o_net = format!("{ortho_prefix}_{bit}");
            let o_start = (0, y, -5);
            let o_end = (0, y, 7);
            if bit == overlap {
                let xa: i32 = if (overlap - 1) % 2 == 1 { -3 } else { 3 };
                put_d(&mut tmp, o_start, &o_net)?;
                let xs = xa.signum();
                let mut xc = 0;
                loop {
                    put_d(&mut tmp, (xc, y, -4), &o_net)?;
                    if xc == xa {
                        break;
                    }
                    xc += xs;
                }
                put_d(&mut tmp, (xa, y, -3), &o_net)?;
                tmp.rep((xa, y, -2), Dir::South.repeater_toward())?;
                for z in -1..=3 {
                    put_d(&mut tmp, (xa, y, z), &o_net)?;
                }
                tmp.rep((xa, y, 4), Dir::South.repeater_toward())?;
                put_d(&mut tmp, (xa, y, 5), &o_net)?;
                xc = xa;
                loop {
                    put_d(&mut tmp, (xc, y, 6), &o_net)?;
                    if xc == 0 {
                        break;
                    }
                    xc -= xs;
                }
                put_d(&mut tmp, o_end, &o_net)?;
            } else {
                // Completely above crossing (`y >= y_top + 4`): straight line at `x = 0`!
                put_d(&mut tmp, o_start, &o_net)?;
                put_d(&mut tmp, (0, y, -4), &o_net)?;
                put_d(&mut tmp, (0, y, -3), &o_net)?;
                tmp.rep((0, y, -2), Dir::South.repeater_toward())?;
                for z in -1..=3 {
                    put_d(&mut tmp, (0, y, z), &o_net)?;
                }
                tmp.rep((0, y, 4), Dir::South.repeater_toward())?;
                put_d(&mut tmp, (0, y, 5), &o_net)?;
                put_d(&mut tmp, (0, y, 6), &o_net)?;
                put_d(&mut tmp, o_end, &o_net)?;
            }
            tmp.timing.record(NetTiming::new(&o_net, 2, 0, 12, 4));
            ortho_in.push(o_start);
            ortho_out.push(o_end);
        }
    }

    if x_width > overlap {
        for bit in overlap..x_width {
            let y = y_base + 2 * bit as i32;
            let c_net = format!("{cross_prefix}_{bit}");
            let c_start = (-10, y, 0);
            let c_end = (11, y, 0);
            if bit == overlap && (overlap - 1).is_multiple_of(2) {
                // Avoid even hop apex at `z = 0` by running flat along `z = 2`!
                put_d(&mut tmp, c_start, &c_net)?;
                for z in 0..=2 {
                    put_d(&mut tmp, (-9, y, z), &c_net)?;
                }
                put_d(&mut tmp, (-8, y, 2), &c_net)?;
                tmp.rep((-7, y, 2), Dir::East.repeater_toward())?;
                for x in -6..=6 {
                    put_d(&mut tmp, (x, y, 2), &c_net)?;
                }
                tmp.rep((7, y, 2), Dir::East.repeater_toward())?;
                put_d(&mut tmp, (8, y, 2), &c_net)?;
                put_d(&mut tmp, (9, y, 2), &c_net)?;
                for z in (0..=2).rev() {
                    put_d(&mut tmp, (10, y, z), &c_net)?;
                }
                put_d(&mut tmp, c_end, &c_net)?;
            } else {
                // Straight flat run along `z = 0`!
                put_d(&mut tmp, c_start, &c_net)?;
                put_d(&mut tmp, (-9, y, 0), &c_net)?;
                put_d(&mut tmp, (-8, y, 0), &c_net)?;
                tmp.rep((-7, y, 0), Dir::East.repeater_toward())?;
                for x in -6..=6 {
                    put_d(&mut tmp, (x, y, 0), &c_net)?;
                }
                tmp.rep((7, y, 0), Dir::East.repeater_toward())?;
                put_d(&mut tmp, (8, y, 0), &c_net)?;
                put_d(&mut tmp, (9, y, 0), &c_net)?;
                put_d(&mut tmp, (10, y, 0), &c_net)?;
                put_d(&mut tmp, c_end, &c_net)?;
            }
            tmp.timing.record(NetTiming::new(&c_net, 2, 0, 21, 4));
            cross_in.push(c_start);
            cross_out.push(c_end);
        }
    }

    let mirrored = if x_dir == 1 && z_dir == 1 {
        tmp.tile
    } else {
        mirror(tmp.tile, x_dir, z_dir)
    };
    let xform = |(x, y, z): Point| (cx + x_dir * x, y, cz + z_dir * z);

    for (p, state) in mirrored.build.cells {
        let wp = (p.0 + cx, p.1, p.2 + cz);
        router.put(wp, &state)?;
    }
    for (p, lbl) in mirrored.build.labels {
        let wp = (p.0 + cx, p.1, p.2 + cz);
        router.tile.build.labels.insert(wp, lbl);
    }
    for nt in tmp.timing.nets().values() {
        router.timing.record(nt.clone());
    }

    Ok((
        cross_in.into_iter().map(xform).collect(),
        cross_out.into_iter().map(xform).collect(),
        ortho_in.into_iter().map(xform).collect(),
        ortho_out.into_iter().map(xform).collect(),
    ))
}

/// Exact Z span (`|z_end - z_start|`) of an even/odd 1:1 diagonal M1↔M2 ramp for `total_dy > 0`.
fn m2_ramp_len(total_dy: i32) -> i32 {
    debug_assert!(total_dy > 0);
    let n_ref = (total_dy - 1) / 10;
    total_dy + 3 * n_ref + 7
}

/// Emit a DRC-clean, zero-crosstalk 3D even/odd 1:1 diagonal bus ramp along Z (`z_dir ∈ {+1, -1}`),
/// lifting (`y_end > y_start`) or dropping (`y_end < y_start`) a `width`-bit 2Y-pitched bus between
/// `y_start` and `y_end` using ONLY columns `x_even` (even bits) and `x_odd` (`x_even ± 2`, odd bits).
///
/// Places dust endpoints at `(x_even, y_start + 2*bit, z_start)` and `(x_even, y_end + 2*bit, z_end)`
/// so caller segments connect cleanly with `first = true` / `last = true` repeaters!
#[allow(clippy::too_many_arguments)]
fn emit_m2_ramp(
    router: &mut BoardRouter,
    prefix: &str,
    x_even: i32,
    x_odd: i32,
    z_start: i32,
    z_dir: i32,
    y_start: i32,
    y_end: i32,
    width: usize,
) -> Result<i32, HdlError> {
    let dy_step = (y_end - y_start).signum();
    let total_dy = (y_end - y_start).abs();
    let travel_dir = if z_dir > 0 { Dir::South } else { Dir::North };
    let mid_x = (x_even + x_odd) / 2;

    let put_dust = |r: &mut BoardRouter, p: Point, lbl: &str| -> Result<(), HdlError> {
        // Alternating lanes provide four blocks of vertical clearance on the stairs.
        r.on_solid(p, DUST)?;
        r.tile.build.labels.insert(p, lbl.to_owned());
        Ok(())
    };

    let mut z_final = z_start;
    for bit in 0..width {
        let lbl = format!("{prefix}_{bit}");
        let is_even = bit % 2 == 0;
        let xp = if is_even { x_even } else { x_odd };
        let y0 = y_start + 2 * bit as i32;

        // 1. Entry split at `z_start` + 1-block flat isolation before entry repeater.
        if is_even {
            put_dust(router, (x_even, y0, z_start), &lbl)?;
        } else {
            put_dust(router, (x_even, y0, z_start), &lbl)?;
            put_dust(router, (mid_x, y0, z_start), &lbl)?;
            put_dust(router, (x_odd, y0, z_start), &lbl)?;
        }
        put_dust(router, (xp, y0, z_start + z_dir), &lbl)?;

        // 2. Entry repeater + flat launch dust.
        let mut zc = z_start + 2 * z_dir;
        let mut yc = y0;
        router.rep((xp, yc, zc), travel_dir.repeater_toward())?;
        zc += z_dir;
        put_dust(router, (xp, yc, zc), &lbl)?;
        zc += z_dir;

        // 3. Main 1:1 diagonal stair with periodic repeater refresh every 10 steps (`ss >= 5`).
        let mut rem = total_dy;
        let mut chunk = 0;
        let mut reps = 2usize;
        while rem > 0 {
            if chunk == 10 {
                put_dust(router, (xp, yc, zc), &lbl)?;
                zc += z_dir;
                router.rep((xp, yc, zc), travel_dir.repeater_toward())?;
                reps += 1;
                zc += z_dir;
                put_dust(router, (xp, yc, zc), &lbl)?;
                zc += z_dir;
                chunk = 0;
            }
            yc += dy_step;
            put_dust(router, (xp, yc, zc), &lbl)?;
            zc += z_dir;
            rem -= 1;
            chunk += 1;
        }

        // 4. Exit refresh repeater + 1-block flat isolation + rejoin at `z_rejoin`.
        put_dust(router, (xp, yc, zc), &lbl)?;
        zc += z_dir;
        router.rep((xp, yc, zc), travel_dir.repeater_toward())?;
        zc += z_dir;
        put_dust(router, (xp, yc, zc), &lbl)?;
        zc += z_dir;
        let z_rejoin = zc;
        if is_even {
            put_dust(router, (x_even, yc, z_rejoin), &lbl)?;
        } else {
            put_dust(router, (x_odd, yc, z_rejoin), &lbl)?;
            put_dust(router, (mid_x, yc, z_rejoin), &lbl)?;
            put_dust(router, (x_even, yc, z_rejoin), &lbl)?;
        }
        z_final = z_rejoin;

        router.timing.record(NetTiming::new(
            &lbl,
            reps,
            0,
            (z_rejoin - z_start).unsigned_abs() as usize + total_dy as usize,
            (reps * 2) as u32,
        ));
    }

    Ok(z_final)
}

/// Route one multi-bit channel bus `bp`, stitching cleanly through any `PlannedCrossing`s along
/// its exit Z-stub, horizontal X-trunk, and entry Z-stub!
fn route_channel_bus(
    router: &mut BoardRouter,
    bus: &BusNetSpec,
    bp_idx: usize,
    bp: &BusPlan,
    all_bus_plans: &[BusPlan],
    crossings: &[PlannedCrossing],
    cross_eps: &[(Vec<Point>, Vec<Point>, Vec<Point>, Vec<Point>)],
) -> Result<(), HdlError> {
    // Handle same-channel `WireOr` horizontal trunk taps (e.g. `wb_cca` tapping directly into
    // `vcoll2_rf_data`'s North horizontal trunk via `BoardRouter::or_into` — zero repeater side-lock!).
    if let Some(host_idx) = bp.or_trunk_tap {
        let host = &all_bus_plans[host_idx];
        let z_target = host.z_lane;
        let z_dir = (z_target - bp.z_out).signum();
        let tap_x = [bp.x_out, bp.x_out + 1, bp.x_out - 1, bp.x_out + 2, bp.x_out - 2]
            .into_iter()
            .find(|&tx| {
                (0..bp.width).all(|bit| {
                    let y = bp.start_pts[bit].1;
                    router
                        .tile
                        .build
                        .cells
                        .get(&(tx, y, z_target))
                        .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
                })
            })
            .ok_or_else(|| {
                err(format!(
                    "or_trunk_tap {}: no dust cell found on host trunk at x≈{}, z={}",
                    bus.name, bp.x_out, z_target
                ))
            })?;
        for bit in 0..bp.width {
            let sp = bp.start_pts[bit];
            let y = sp.1;
            let mut pts = vec![sp];
            if sp.0 != tap_x {
                push_dedup(&mut pts, (tap_x, y, bp.z_out));
            }
            push_dedup(&mut pts, (tap_x, y, z_target - z_dir));
            router.or_into(
                &format!("{}_{bit}", bus.name),
                &pts,
                (tap_x, y, z_target),
            )?;
        }
        let mut best_nt: Option<NetTiming> = None;
        for bit in 0..bp.width {
            if let Some(nt) = router.timing.get(&format!("{}_{bit}", bus.name)) {
                if best_nt
                    .as_ref()
                    .is_none_or(|cur| nt.delay_gt > cur.delay_gt)
                {
                    best_nt = Some(nt.clone());
                }
            }
        }
        if let Some(nt) = best_nt {
            router.timing.record(NetTiming::new(
                &bus.name,
                nt.repeaters,
                0,
                nt.length,
                nt.delay_gt,
            ));
        }
        return Ok(());
    }
    // Handle elevated Metal-2+ (`metal_tier >= 1`) 3D overpass buses:
    // M1 exit stub -> 3D even/odd ramp UP -> M2+ horizontal trunk -> 3D ramp DOWN -> M1 entry!
    if bp.metal_tier > 0 {
        let (z_via_start, x_out_odd, x_in_odd) = bp
            .m2_via
            .expect("metal_tier > 0 bus must have m2_via coordinates");
        let z_out_dir = (bp.z_lane - z_via_start).signum();
        let z_in_dir = -z_out_dir;
        let y_s0 = bp.start_pts[0].1;
        let y_d0 = bp.dst_pts[0].1;
        let y_elev = bp.m2_y_elev;

        // 1. Place the UP ramp (`x_out`) and DOWN ramp (`x_in`) inside the open Via Zone.
        let z_via_end_out = emit_m2_ramp(
            router,
            &format!("{}_m2u", bus.name),
            bp.x_out,
            x_out_odd,
            z_via_start,
            z_out_dir,
            y_s0,
            y_elev,
            bp.width,
        )?;
        let ramp_len_dn = m2_ramp_len(y_elev - y_d0);
        let z_via_end_in = z_via_start + z_out_dir * ramp_len_dn;
        let z_via_start_in = emit_m2_ramp(
            router,
            &format!("{}_m2d", bus.name),
            bp.x_in,
            x_in_odd,
            z_via_end_in,
            z_in_dir,
            y_elev,
            y_d0,
            bp.width,
        )?;
        debug_assert_eq!(z_via_start_in, z_via_start);

        // 2. Leg 1 (M1): `start_pts -> (x_out, y_s, z_via_start)` with `last = true`.
        let mut leg1_paths: Vec<Vec<Point>> = Vec::with_capacity(bp.width);
        for bit in 0..bp.width {
            let sp = bp.start_pts[bit];
            let mut pts = vec![sp];
            if !bp.from_fanout_trunk && sp.0 != bp.x_out {
                push_dedup(&mut pts, (bp.x_out, sp.1, bp.z_out));
            }
            push_dedup(&mut pts, (bp.x_out, sp.1, z_via_start - z_out_dir));
            leg1_paths.push(pts);
        }
        router.route_bus(&format!("{}_l1", bus.name), &leg1_paths, true, true)?;

        // 3. Leg 2 (M2+): `(x_out, y_elev, z_via_end_out) -> (x_out, y_elev, z_lane) -> (x_in, y_elev, z_lane) -> (x_in, y_elev, z_via_end_in)`.
        let mut leg2_paths: Vec<Vec<Point>> = Vec::with_capacity(bp.width);
        for bit in 0..bp.width {
            let ye = y_elev + 2 * bit as i32;
            let mut pts = vec![(bp.x_out, ye, z_via_end_out)];
            push_dedup(&mut pts, (bp.x_out, ye, bp.z_lane));
            push_dedup(&mut pts, (bp.x_in, ye, bp.z_lane));
            push_dedup(&mut pts, (bp.x_in, ye, z_via_end_in + z_out_dir));
            leg2_paths.push(pts);
        }
        router.route_bus(&format!("{}_l2", bus.name), &leg2_paths, true, true)?;

        // 4. Leg 3 (M1): `(x_in, y_d, z_via_start_in) -> destination tail`.
        let mut leg3_paths: Vec<Vec<Point>> = Vec::with_capacity(bp.width);
        let mut or_targets: Vec<Option<Point>> = Vec::with_capacity(bp.width);
        for bit in 0..bp.width {
            let yd = bp.dst_pts[bit].1;
            let mut pts = vec![(bp.x_in, yd, z_via_start_in)];
            let or_tgt = append_destination_tail(&mut pts, bp, bit, yd, router)?;
            leg3_paths.push(pts);
            or_targets.push(or_tgt);
        }
        if or_targets[0].is_some() {
            for bit in 0..bp.width {
                let lbl = format!("{}_l3_{bit}", bus.name);
                router.or_into(&lbl, &leg3_paths[bit], or_targets[bit].unwrap())?;
            }
        } else {
            router.route_bus(&format!("{}_l3", bus.name), &leg3_paths, true, true)?;
        }
        // Record aggregate M2 bus timing under `bus.name` (max across bits of l1+l2+l3).
        let mut max_rep = 0usize;
        let mut max_len = 0usize;
        let mut max_gt = 0u32;
        for bit in 0..bp.width {
            let mut rep = 0usize;
            let mut len = 0usize;
            let mut gt = 0u32;
            for leg in ["l1", "l2", "l3"] {
                if let Some(nt) = router.timing.get(&format!("{}_{leg}_{bit}", bus.name)) {
                    rep += nt.repeaters;
                    len += nt.length;
                    gt += nt.delay_gt;
                }
            }
            if gt >= max_gt {
                max_gt = gt;
                max_rep = rep;
                max_len = len;
            }
        }
        router.timing.record(NetTiming::new(
            &bus.name,
            max_rep,
            0,
            max_len,
            max_gt,
        ));
        return Ok(());
    }

    // Handle `TwoRowUFold` West perimeter bypass (completely outside all macro rows and `Mid` tracks!).
    if let Some((x_bp, z_from, z_to)) = bp.bypass_x {
        let mut bit_paths: Vec<Vec<Point>> = Vec::with_capacity(bp.width);
        let mut or_targets: Vec<Option<Point>> = Vec::with_capacity(bp.width);
        for bit in 0..bp.width {
            let sp = bp.start_pts[bit];
            let dp = bp.dst_pts[bit];
            let y_s = sp.1;
            let y_d = dp.1;
            let mut pts = vec![sp];
            if !bp.from_fanout_trunk && sp.0 != bp.x_out {
                push_dedup(&mut pts, (bp.x_out, y_s, bp.z_out));
            }
            push_dedup(&mut pts, (bp.x_out, y_s, z_from));
            push_dedup(&mut pts, (x_bp, y_s, z_from));
            if y_s != y_d {
                let sdir = (z_to - z_from).signum();
                let st = (x_bp, y_s, z_from + sdir * 2);
                push_dedup(&mut pts, st);
                let after = push_stair(&mut pts, st, y_d - y_s, 0, sdir);
                if after.2 != z_to {
                    push_dedup(&mut pts, (x_bp, y_d, z_to));
                }
            } else {
                push_dedup(&mut pts, (x_bp, y_d, z_to));
            }
            push_dedup(&mut pts, (bp.x_in, y_d, z_to));
            let or_tgt = append_destination_tail(&mut pts, bp, bit, y_d, router)?;
            bit_paths.push(pts);
            or_targets.push(or_tgt);
        }
        if or_targets[0].is_some() {
            for bit in 0..bp.width {
                let lbl = format!("{}_{bit}", bus.name);
                router.or_into(&lbl, &bit_paths[bit], or_targets[bit].unwrap())?;
            }
        } else {
            router.route_bus(&bus.name, &bit_paths, true, true)?;
        }
        let mut best_nt: Option<NetTiming> = None;
        for bit in 0..bp.width {
            if let Some(nt) = router.timing.get(&format!("{}_{bit}", bus.name)) {
                if best_nt
                    .as_ref()
                    .is_none_or(|cur| nt.delay_gt > cur.delay_gt)
                {
                    best_nt = Some(nt.clone());
                }
            }
        }
        if let Some(nt) = best_nt {
            router.timing.record(NetTiming::new(
                &bus.name,
                nt.repeaters,
                0,
                nt.length,
                nt.delay_gt,
            ));
        }
        return Ok(());
    }

    let x_dir = if bp.x_in >= bp.x_out { 1 } else { -1 };
    let z_out_dir = (bp.z_lane - bp.z_out).signum();
    let z_in_dir = (bp.z_in - bp.z_lane).signum();

    // Collect crossings along our 3 legs:
    // 1. Out Z-stub (`x = bp.x_out`, `z_out -> z_lane`)
    // 2. X-trunk (`z = bp.z_lane`, `x_out -> x_in`)
    // 3. In Z-stub (`x = bp.x_in`, `z_lane -> z_in`)
    let mut out_cross: Vec<usize> = crossings
        .iter()
        .enumerate()
        .filter(|(_, c)| c.z_bus == bp_idx && c.z_is_out_stub)
        .map(|(i, _)| i)
        .collect();
    out_cross.sort_by_key(|&i| (crossings[i].cz - bp.z_out) * z_out_dir);

    let mut x_cross: Vec<usize> = crossings
        .iter()
        .enumerate()
        .filter(|(_, c)| c.x_bus == bp_idx)
        .map(|(i, _)| i)
        .collect();
    x_cross.sort_by_key(|&i| (crossings[i].cx - bp.x_out) * x_dir);

    let mut in_cross: Vec<usize> = crossings
        .iter()
        .enumerate()
        .filter(|(_, c)| c.z_bus == bp_idx && !c.z_is_out_stub)
        .map(|(i, _)| i)
        .collect();
    in_cross.sort_by_key(|&i| (crossings[i].cz - bp.z_lane) * z_in_dir);

    // For each bit, assemble the ordered list of continuous `(points, first, last, or_target)` segments!
    let mut seg_count = 0usize;
    let total_crossings = out_cross.len() + x_cross.len() + in_cross.len();

    if total_crossings == 0 {
        // Fast path: single continuous multi-bit bus routed directly via `BoardRouter::route_bus`
        // or `BoardRouter::or_into`!
        let mut bit_paths: Vec<Vec<Point>> = Vec::with_capacity(bp.width);
        let mut or_targets: Vec<Option<Point>> = Vec::with_capacity(bp.width);

        for bit in 0..bp.width {
            let sp = bp.start_pts[bit];
            let dp = bp.dst_pts[bit];
            let y_s = sp.1;
            let y_d = dp.1;
            let mut pts = vec![sp];

            // 1. Exit horizontal stub from `sp` to `(bp.x_out, y_s, bp.z_out)`.
            if !bp.from_fanout_trunk && sp.0 != bp.x_out {
                push_dedup(&mut pts, (bp.x_out, y_s, bp.z_out));
            }
            // 2. Out Z-stub to `bp.z_lane`.
            push_dedup(&mut pts, (bp.x_out, y_s, bp.z_lane));
            // 3. Horizontal X-trunk (with `push_stair` if `y_s != y_d`).
            if y_s != y_d {
                let stair_start = (bp.x_out + x_dir * 2, y_s, bp.z_lane);
                push_dedup(&mut pts, stair_start);
                let after = push_stair(&mut pts, stair_start, y_d - y_s, x_dir, 0);
                if after.0 != bp.x_in {
                    push_dedup(&mut pts, (bp.x_in, y_d, bp.z_lane));
                }
            } else {
                push_dedup(&mut pts, (bp.x_in, y_d, bp.z_lane));
            }
            // 4. Entry Z-stub + destination landing!
            let or_tgt = append_destination_tail(&mut pts, bp, bit, y_d, router)?;
            bit_paths.push(pts);
            or_targets.push(or_tgt);
        }

        if or_targets[0].is_some() {
            for bit in 0..bp.width {
                let lbl = format!("{}_{bit}", bus.name);
                router.or_into(&lbl, &bit_paths[bit], or_targets[bit].unwrap())?;
            }
        } else {
            router.route_bus(&bus.name, &bit_paths, true, true)?;
        }
        let mut best_nt: Option<NetTiming> = None;
        for bit in 0..bp.width {
            if let Some(nt) = router.timing.get(&format!("{}_{bit}", bus.name)) {
                if best_nt
                    .as_ref()
                    .is_none_or(|cur| nt.delay_gt > cur.delay_gt)
                {
                    best_nt = Some(nt.clone());
                }
            }
        }
        if let Some(nt) = best_nt {
            router.timing.record(NetTiming::new(
                &bus.name,
                nt.repeaters,
                0,
                nt.length,
                nt.delay_gt,
            ));
        }
        return Ok(());
    }

    // Crossing path: split into clean repeater-terminated segments around every `even_odd_bus_cross`!
    let mut cur_pts: Vec<Vec<Point>> = (0..bp.width)
        .map(|bit| {
            let sp = bp.start_pts[bit];
            let mut v = vec![sp];
            if !bp.from_fanout_trunk && sp.0 != bp.x_out {
                push_dedup(&mut v, (bp.x_out, sp.1, bp.z_out));
            }
            v
        })
        .collect();

    // Leg 1: Out Z-stub crossings.
    for ci in out_cross {
        let cr = &crossings[ci];
        let (_, _, ref ortho_in, ref ortho_out) = cross_eps[ci];
        for bit in 0..bp.width {
            let oi = ortho_in[bit];
            let stop = (oi.0, oi.1, oi.2 - cr.z_dir);
            push_dedup(&mut cur_pts[bit], stop);
        }
        router.route_bus(&format!("{}_s{seg_count}", bus.name), &cur_pts, true, true)?;
        seg_count += 1;
        cur_pts = (0..bp.width).map(|bit| vec![ortho_out[bit]]).collect();
    }

    // Reach corner `(bp.x_out, y, bp.z_lane)`.
    for bit in 0..bp.width {
        let y = bp.start_pts[bit].1;
        push_dedup(&mut cur_pts[bit], (bp.x_out, y, bp.z_lane));
    }

    // Leg 2: X-trunk crossings.
    for ci in x_cross {
        let cr = &crossings[ci];
        let (ref cross_in, ref cross_out, _, _) = cross_eps[ci];
        for bit in 0..bp.width {
            let ci_pt = cross_in[bit];
            let stop = (ci_pt.0 - cr.x_dir, ci_pt.1, ci_pt.2);
            push_dedup(&mut cur_pts[bit], stop);
        }
        router.route_bus(&format!("{}_s{seg_count}", bus.name), &cur_pts, true, true)?;
        seg_count += 1;
        cur_pts = (0..bp.width).map(|bit| vec![cross_out[bit]]).collect();
    }

    // Reach corner `(bp.x_in, y, bp.z_lane)`.
    for bit in 0..bp.width {
        let y = bp.dst_pts[bit].1;
        push_dedup(&mut cur_pts[bit], (bp.x_in, y, bp.z_lane));
    }

    // Leg 3: In Z-stub crossings.
    for ci in in_cross {
        let cr = &crossings[ci];
        let (_, _, ref ortho_in, ref ortho_out) = cross_eps[ci];
        for bit in 0..bp.width {
            let oi = ortho_in[bit];
            let stop = (oi.0, oi.1, oi.2 - cr.z_dir);
            push_dedup(&mut cur_pts[bit], stop);
        }
        router.route_bus(&format!("{}_s{seg_count}", bus.name), &cur_pts, true, true)?;
        seg_count += 1;
        cur_pts = (0..bp.width).map(|bit| vec![ortho_out[bit]]).collect();
    }

    // Final leg into destination pin / Wire-OR hub!
    let mut or_targets: Vec<Option<Point>> = Vec::with_capacity(bp.width);
    for bit in 0..bp.width {
        let y_d = bp.dst_pts[bit].1;
        let tgt = append_destination_tail(&mut cur_pts[bit], bp, bit, y_d, router)?;
        or_targets.push(tgt);
    }

    if or_targets[0].is_some() {
        for bit in 0..bp.width {
            let lbl = format!("{}_s{seg_count}_{bit}", bus.name);
            router.or_into(&lbl, &cur_pts[bit], or_targets[bit].unwrap())?;
        }
    } else {
        router.route_bus(
            &format!("{}_s{seg_count}", bus.name),
            &cur_pts,
            true,
            true,
        )?;
    }

    // Record aggregate bus timing under `bus.name` (max across bits of segment sums + 4 gt per crossing!).
    let mut total_rep = 0usize;
    let mut total_len = 0usize;
    let mut total_gt = 0u32;
    for bit in 0..bp.width {
        let mut b_rep = 0usize;
        let mut b_len = 0usize;
        let mut b_gt = 0u32;
        for s in 0..=seg_count {
            if let Some(nt) = router.timing.get(&format!("{}_s{s}_{bit}", bus.name)) {
                b_rep += nt.repeaters;
                b_len += nt.length;
                b_gt += nt.delay_gt;
            }
        }
        b_gt += (total_crossings as u32) * 4;
        if b_gt >= total_gt {
            total_gt = b_gt;
            total_rep = b_rep;
            total_len = b_len;
        }
    }
    router.timing.record(NetTiming::new(
        &bus.name,
        total_rep,
        0,
        total_len,
        total_gt,
    ));

    Ok(())
}

/// Append the destination Z-stub and entry lead for one bit of `bp`, returning `Some(hub_pt)`
/// when `BoardRouter::or_into` should be used.
fn append_destination_tail(
    pts: &mut Vec<Point>,
    bp: &BusPlan,
    bit: usize,
    y_d: i32,
    router: &mut BoardRouter,
) -> Result<Option<Point>, HdlError> {
    match bp.approach {
        HubApproach::Direct => {
            let dp = bp.dst_pts[bit];
            if bp.multi_reader_floor {
                // Multi-reader floor lever: replace lever with DUST and end 1 block before it
                // so the final repeater drives the dust cell (powering all adjacent readers!).
                let (ex, ez) = bp.dst_entry_dir.delta();
                let pre = (dp.0 - ex, y_d, dp.2 - ez);
                let pre2 = (dp.0 - 2 * ex, y_d, dp.2 - 2 * ez);
                push_dedup(pts, (bp.x_in, y_d, pre2.2));
                push_dedup(pts, pre2);
                push_dedup(pts, pre);
                if router
                    .tile
                    .build
                    .cells
                    .get(&dp)
                    .is_some_and(|s| s.starts_with("minecraft:lever"))
                {
                    router.replace(dp, DUST)?;
                    router
                        .tile
                        .build
                        .labels
                        .insert(dp, format!("pin_{}_{bit}", bp.bus_idx));
                }
                Ok(None)
            } else {
                push_dedup(pts, (bp.x_in, y_d, dp.2));
                push_dedup(pts, dp);
                Ok(None)
            }
        }
        HubApproach::HubStraight => {
            let hp = bp.hub_pts[bit];
            let step_x = if bp.dst_entry_dir == Dir::West { 1 } else { -1 };
            push_dedup(pts, (bp.x_in, y_d, hp.2));
            push_dedup(pts, (hp.0 + step_x, y_d, hp.2));
            Ok(Some(hp))
        }
        HubApproach::HubSouth => {
            let hp = bp.hub_pts[bit];
            push_dedup(pts, (hp.0, y_d, hp.2 + 1));
            Ok(Some(hp))
        }
        HubApproach::HubNorth => {
            let hp = bp.hub_pts[bit];
            push_dedup(pts, (hp.0, y_d, hp.2 - 1));
            Ok(Some(hp))
        }
    }
}

/// Route a [`BusRouteMode::VerticalControl`] net using `glow_riser_up`, `spiral_drop_down`,
/// or `top_bottom_control_fanout` (for 1-to-N fanout).
#[allow(clippy::too_many_arguments)]
fn route_vertical_control(
    router: &mut BoardRouter,
    bus: &BusNetSpec,
    src_pts: &[Point],
    dst_pts: &[Point],
    src_aabb: (Point, Point),
    dst_aabb: (Point, Point),
    all_aabbs: &[(Point, Point)],
    ctl_z_cursor: &mut i32,
    ctl_x_cursor: &mut i32,
    used_stub_xs: &mut Vec<i32>,
    crossings: &[PlannedCrossing],
) -> Result<(), HdlError> {
    let src = src_pts[0];
    let dst_info = infer_input_info(&router.tile, dst_pts);

    // Case A: 1-bit -> N-bit vertical control fanout (using `top_bottom_control_fanout` when N in {16, 24, 32}).
    if src_pts.len() == 1 && dst_pts.len() > 1 {
        let width = dst_pts.len();
        let y_base = dst_pts[0].1;
        let fx = *ctl_x_cursor - 6;
        let fz = dst_pts[0].2 - 4;
        *ctl_x_cursor -= 22;

        if matches!(width, 16 | 24 | 32) {
            let ep = top_bottom_control_fanout(
                router,
                &bus.name,
                fx,
                y_base,
                fz,
                width,
                BusPitch::Packed2,
                DualEndDrive::SingleBottomWithExpressRiser,
            )?;
            let u_entry = ep
                .unified_entry
                .expect("SingleBottomWithExpressRiser has unified_entry");
            // Connect `src` -> `u_entry` (with vertical riser/drop if `src.1 != u_entry.1`).
            route_single_bit_vertical(
                router,
                &format!("{}_feed", bus.name),
                src,
                (u_entry.0 - 1, u_entry.1, u_entry.2),
                src_aabb,
                all_aabbs,
                ctl_z_cursor,
                used_stub_xs,
                crossings,
                false,
            )?;
            // Connect `ep.outputs[bit]` -> `dst_pts[bit]` via `BoardRouter::route_bus`.
            let bit_paths: Vec<Vec<Point>> = (0..width)
                .map(|b| {
                    let op = ep.outputs[b];
                    let dp = dst_pts[b];
                    let mut v = vec![op];
                    push_dedup(&mut v, (op.0, op.1, op.2 + 2));
                    push_dedup(&mut v, (dp.0 - 3, op.1, op.2 + 2));
                    push_dedup(&mut v, (dp.0 - 3, dp.1, dp.2));
                    push_dedup(&mut v, dp);
                    v
                })
                .collect();
            router.route_bus(&format!("{}_out", bus.name), &bit_paths, true, true)?;
            return Ok(());
        } else {
            // General N-bit fanout via a single `glow_riser_up` or parallel paths.
            for (bit, &dp) in dst_pts.iter().enumerate() {
                let mut zc = *ctl_z_cursor + (bit as i32) * 4;
                route_single_bit_vertical(
                    router,
                    &format!("{}_{bit}", bus.name),
                    src,
                    dp,
                    src_aabb,
                    all_aabbs,
                    &mut zc,
                    used_stub_xs,
                    crossings,
                    true,
                )?;
            }
            *ctl_z_cursor += (dst_pts.len() as i32) * 4 + 4;
            return Ok(());
        }
    }

    // Case B: 1-bit -> 1-bit vertical control signal (`glow_riser_up` / `spiral_drop_down` / flat).
    let dst = dst_pts[0];
    let _ = dst_aabb;
    if dst_info.multi_reader_floor {
        let (ex, ez) = dst_info.entry_dir.delta();
        let pre = (dst.0 - ex, dst.1, dst.2 - ez);
        if router
            .tile
            .build
            .cells
            .get(&dst)
            .is_some_and(|s| s.starts_with("minecraft:lever"))
        {
            router.replace(dst, DUST)?;
            router
                .tile
                .build
                .labels
                .insert(dst, format!("{}_pin", bus.name));
        }
        route_single_bit_vertical(
            router,
            &bus.name,
            src,
            pre,
            src_aabb,
            all_aabbs,
            ctl_z_cursor,
            used_stub_xs,
            crossings,
            false,
        )
    } else {
        route_single_bit_vertical(
            router,
            &bus.name,
            src,
            dst,
            src_aabb,
            all_aabbs,
            ctl_z_cursor,
            used_stub_xs,
            crossings,
            true,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn route_single_bit_vertical(
    router: &mut BoardRouter,
    name: &str,
    src: Point,
    dst: Point,
    src_aabb: (Point, Point),
    all_aabbs: &[(Point, Point)],
    ctl_z_cursor: &mut i32,
    used_stub_xs: &mut Vec<i32>,
    crossings: &[PlannedCrossing],
    dst_is_lever: bool,
) -> Result<(), HdlError> {
    let z_lane = *ctl_z_cursor;
    *ctl_z_cursor += 10;

    // Pick `x_out` strictly clear of all allocated multi-bit stub X columns, every
    // `even_odd_bus_cross` bridge's `[cx - 14, cx + 14]` X footprint, AND every macro AABB
    // whose Y and Z ranges overlap the outgoing vertical stub `(x_out, src.1, src.2..=z_lane)`!
    let out_z_lo = src.2.min(z_lane);
    let out_z_hi = src.2.max(z_lane);
    let mut x_out = (src.0 + 3).max(src_aabb.1 .0 + 3);
    while used_stub_xs.iter().any(|&u| (u - x_out).abs() < 3)
        || crossings.iter().any(|c| (c.cx - x_out).abs() <= 14)
        || all_aabbs.iter().any(|a| {
            x_out >= a.0 .0 - 2
                && x_out <= a.1 .0 + 2
                && src.1 >= a.0 .1 - 1
                && src.1 <= a.1 .1 + 1
                && out_z_hi >= a.0 .2 - 2
                && out_z_lo <= a.1 .2 + 2
        })
    {
        x_out += 1;
    }
    used_stub_xs.push(x_out);

    let tx = x_out + 4;
    let tz = z_lane;

    // Pick `x_in` clear of overlapping-Y stubs/crossings, the tower's `[tx - 3, tx + 5]` footprint
    // (preventing 180-degree self-reversal!), and any macro AABB overlapping `(x_in, dst.1, dst.2..=z_lane+8)`.
    let in_z_lo = dst.2.min(z_lane + 8);
    let in_z_hi = dst.2.max(z_lane + 8);
    let mut x_in = dst.0 - 3;
    while (dst.1 >= 0 && used_stub_xs.iter().any(|&u| (u - x_in).abs() < 3))
        || crossings.iter().any(|c| {
            dst.1 >= c.y_base - 1
                && dst.1 <= c.y_base + 2 * (c.x_width.max(c.z_width) as i32) + 2
                && (c.cx - x_in).abs() <= 14
        })
        || (src.1 != dst.1 && (x_in >= tx - 3 && x_in <= tx + 5))
        || all_aabbs.iter().any(|a| {
            x_in >= a.0 .0 - 2
                && x_in <= a.1 .0 + 2
                && dst.1 >= a.0 .1 - 1
                && dst.1 <= a.1 .1 + 1
                && in_z_hi >= a.0 .2 - 2
                && in_z_lo <= a.1 .2 + 2
        })
    {
        x_in -= 1;
    }
    used_stub_xs.push(x_in);

    if src.1 == dst.1 {
        let mut pts = vec![src];
        push_dedup(&mut pts, (x_out, src.1, src.2));
        push_dedup(&mut pts, (x_out, src.1, z_lane));
        push_dedup(&mut pts, (x_in, dst.1, z_lane));
        push_dedup(&mut pts, (x_in, dst.1, dst.2));
        push_dedup(&mut pts, dst);
        let _ = dst_is_lever;
        router.path(name, &pts, true, true)?;
        return Ok(());
    }

    // Place vertical tower at `(tx, tz)` strictly south of everything along `z_lane`!
    let tower_ep = if dst.1 > src.1 {
        // Climbing UP -> compact 2×1 `glow_riser_up`!
        router.glow_riser_up(
            &format!("{name}_up"),
            tx,
            tz,
            src.1,
            dst.1,
            Dir::West,
            Dir::South,
        )?
    } else {
        // Dropping DOWN -> compact 3×3 `spiral_drop_down`!
        router.spiral_drop_down(
            &format!("{name}_dn"),
            tx,
            tz,
            src.1,
            dst.1,
            Dir::West,
            Dir::South,
        )?
    };

    // Route `src` -> `tower_ep.entry` (stopping 1 block west of `tower_ep.entry` so repeater drives it!).
    let mut hi_pts = vec![src];
    push_dedup(&mut hi_pts, (x_out, src.1, src.2));
    push_dedup(&mut hi_pts, (x_out, src.1, tower_ep.entry.2));
    push_dedup(
        &mut hi_pts,
        (tower_ep.entry.0 - 1, src.1, tower_ep.entry.2),
    );
    let t_hi = router.path(&format!("{name}_in"), &hi_pts, true, true)?;

    // Route `tower_ep.exit` (exiting South!) -> `dst` cleanly around the south perimeter!
    let z_ret = tower_ep.exit.2 + 3;
    let mut lo_pts = vec![tower_ep.exit];
    push_dedup(&mut lo_pts, (tower_ep.exit.0, dst.1, z_ret));
    push_dedup(&mut lo_pts, (x_in, dst.1, z_ret));
    if x_in < dst.0 - 3 && dst.2 + 3 < z_ret {
        // Step east strictly south of neighboring macros (`z = dst.2 + 3`) before turning
        // into the destination macro's immediate west corridor (`x = dst.0 - 3`).
        push_dedup(&mut lo_pts, (x_in, dst.1, dst.2 + 3));
        push_dedup(&mut lo_pts, (dst.0 - 3, dst.1, dst.2 + 3));
        push_dedup(&mut lo_pts, (dst.0 - 3, dst.1, dst.2));
    } else {
        push_dedup(&mut lo_pts, (x_in, dst.1, dst.2));
    }
    push_dedup(&mut lo_pts, dst);
    let t_lo = router.path(&format!("{name}_out"), &lo_pts, true, true)?;

    router.timing.record(NetTiming::new(
        name,
        t_hi.repeaters + tower_ep.repeaters + t_lo.repeaters,
        0,
        t_hi.length + (dst.1 - src.1).unsigned_abs() as usize + t_lo.length,
        t_hi.delay_gt + tower_ep.delay_gt + t_lo.delay_gt,
    ));
    Ok(())
}

// ============================================================================
// 4e. Voxel-Aware 3D Single-Bit VerticalControl Router (Handles Interior & Multi-Facing Pins)
// ============================================================================

/// Returns true iff `(x, y, z)` can safely hold a flat 1-bit wire (dust/repeater + floor at `y - 1`)
/// with zero collisions and zero crosstalk against all existing blocks in `tile`.
fn vctl_cell_clear(
    tile: &Tile,
    p: Point,
    exempt_a: Point,
    exempt_b: Point,
    exempt_c: Point,
) -> bool {
    let (x, y, z) = p;
    let cells = &tile.build.cells;
    if cells.contains_key(&p) || cells.contains_key(&(x, y - 1, z)) {
        return false;
    }
    if cells
        .get(&(x, y - 2, z))
        .is_some_and(|s| s.starts_with("minecraft:redstone_wall_torch"))
    {
        return false;
    }
    if cells.get(&(x, y + 1, z)).is_some_and(|s| {
        s.starts_with("minecraft:redstone_wire") || s.starts_with("minecraft:redstone_wall_torch")
    }) {
        return false;
    }

    let is_exempt = |q: Point| q == exempt_a || q == exempt_b || q == exempt_c;

    // 1-block horizontal air isolation from all active redstone components (prevents dust crosstalk,
    // target coupling, and unintended comparator/repeater side injection).
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let nb = (x + dx, y, z + dz);
        if is_exempt(nb) {
            continue;
        }
        if let Some(st) = cells.get(&nb) {
            if st.starts_with("minecraft:redstone_wire")
                || st.starts_with("minecraft:target")
                || st.starts_with("minecraft:redstone_block")
                || st.starts_with("minecraft:redstone_torch")
                || st.starts_with("minecraft:redstone_wall_torch")
                || st.starts_with("minecraft:repeater")
                || st.starts_with("minecraft:comparator")
            {
                return false;
            }
        }
    }

    // Diagonal dust isolation at `y + 1` and `y - 1`.
    for dy in [-1, 1] {
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let nb = (x + dx, y + dy, z + dz);
            if is_exempt(nb) {
                continue;
            }
            if cells
                .get(&nb)
                .is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
            {
                return false;
            }
        }
    }
    true
}

/// Check if an entire Manhattan waypoint path at fixed `y` is voxel-clear (skipping `pts[0]`
/// and optionally `pts.last()`).
fn vctl_path_clear(
    tile: &Tile,
    pts: &[Point],
    skip_last: bool,
    exempt_a: Point,
    exempt_b: Point,
    exempt_c: Point,
    reserved_rays: &[PinRay],
) -> bool {
    let mut expanded = Vec::new();
    for win in pts.windows(2) {
        let (a, b) = (win[0], win[1]);
        if a.1 != b.1 || (a.0 != b.0 && a.2 != b.2) {
            return false;
        }
        let dx = (b.0 - a.0).signum();
        let dz = (b.2 - a.2).signum();
        let mut cur = a;
        if expanded.is_empty() {
            expanded.push(cur);
        }
        while cur != b {
            cur = (cur.0 + dx, cur.1, cur.2 + dz);
            expanded.push(cur);
        }
    }
    if expanded.len() < 2 {
        return false;
    }
    let end = if skip_last {
        expanded.len() - 1
    } else {
        expanded.len()
    };
    for &p in &expanded[1..end] {
        if hits_pin_ray(p, reserved_rays)
            || !vctl_cell_clear(tile, p, exempt_a, exempt_b, exempt_c)
        {
            return false;
        }
    }
    true
}

#[derive(Clone, Copy)]
struct PinRay {
    pin: Point,
    dx: i32,
    dz: i32,
    len: i32,
}

fn hits_pin_ray(p: Point, rays: &[PinRay]) -> bool {
    for r in rays {
        if p.1 != r.pin.1 {
            continue;
        }
        let x0 = r.pin.0.min(r.pin.0 + r.dx * r.len) - 1;
        let x1 = r.pin.0.max(r.pin.0 + r.dx * r.len) + 1;
        let z0 = r.pin.2.min(r.pin.2 + r.dz * r.len) - 1;
        let z1 = r.pin.2.max(r.pin.2 + r.dz * r.len) + 1;
        if p.0 >= x0 && p.0 <= x1 && p.2 >= z0 && p.2 <= z1 {
            return true;
        }
    }
    false
}

/// 2D voxel-aware A* in the fixed `y` plane from `start` to `goal` (both at `y`).
/// Enforces exact Minecraft redstone clearance via [`vctl_cell_clear`], optional initial heading
/// constraint (guaranteeing straight `first = true` leads!), optional forbidden cell (preventing
/// hairpins through `approach1`), and outward escape rays for all unrouted VerticalControl pins!
#[allow(clippy::too_many_arguments)]
fn astar_2d_vctl(
    tile: &Tile,
    start: Point,
    goal: Point,
    y: i32,
    init_dir: Option<Dir>,
    forbid_cell: Option<Point>,
    exempt_a: Point,
    exempt_b: Point,
    exempt_c: Point,
    reserved_rays: &[PinRay],
) -> Option<Vec<Point>> {
    astar_2d_vctl_weighted(
        tile,
        start,
        goal,
        y,
        init_dir,
        forbid_cell,
        exempt_a,
        exempt_b,
        exempt_c,
        reserved_rays,
        1,
    )
}

#[allow(clippy::too_many_arguments)]
fn astar_2d_vctl_weighted(
    tile: &Tile,
    start: Point,
    goal: Point,
    y: i32,
    init_dir: Option<Dir>,
    forbid_cell: Option<Point>,
    exempt_a: Point,
    exempt_b: Point,
    exempt_c: Point,
    reserved_rays: &[PinRay],
    weight: i32,
) -> Option<Vec<Point>> {
    if start == goal {
        return Some(vec![start]);
    }
    if !vctl_cell_clear(tile, start, exempt_a, exempt_b, exempt_c)
        || !vctl_cell_clear(tile, goal, exempt_a, exempt_b, exempt_c)
    {
        if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
            eprintln!(
                "  [fast_astar] endpoint not clear: start={start:?}(clr={}) goal={goal:?}(clr={})",
                vctl_cell_clear(tile, start, exempt_a, exempt_b, exempt_c),
                vctl_cell_clear(tile, goal, exempt_a, exempt_b, exempt_c),
            );
        }
        return None;
    }
    let ((bx0, _, bz0), (bx1, _, bz1)) = tile.build.bounds();
    let min_x = bx0.min(start.0).min(goal.0) - 48;
    let max_x = bx1.max(start.0).max(goal.0) + 48;
    let min_z = bz0.min(start.2).min(goal.2) - 48;
    let max_z = bz1.max(start.2).max(goal.2) + 48;

    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let init_dir_idx: u8 = match init_dir {
        Some(Dir::East) => 0,
        Some(Dir::West) => 1,
        Some(Dir::South) => 2,
        Some(Dir::North) => 3,
        None => 4,
    };
    type State = (i32, i32, u8);
    let mut dist: HashMap<State, i32> = HashMap::new();
    let mut parent: HashMap<State, State> = HashMap::new();
    let mut heap: BinaryHeap<Reverse<(i32, i32, State)>> = BinaryHeap::new();

    let s0: State = (start.0, start.2, init_dir_idx);
    let h0 = (goal.0 - start.0).abs() + (goal.2 - start.2).abs();
    dist.insert(s0, 0);
    heap.push(Reverse((weight * h0, h0, s0)));

    let mut expansions = 0usize;
    let mut goal_state: Option<State> = None;

    while let Some(Reverse((f, h_cur, cur))) = heap.pop() {
        let g = f - weight * h_cur;
        if g > *dist.get(&cur).unwrap_or(&i32::MAX) {
            continue;
        }
        if cur.0 == goal.0 && cur.1 == goal.2 {
            goal_state = Some(cur);
            break;
        }
        expansions += 1;
        if expansions > 250_000 || (expansions & 0xFFF == 0 && active_deadline_expired()) {
            return None;
        }
        for (di, &(dx, dz)) in DIRS.iter().enumerate() {
            let nx = cur.0 + dx;
            let nz = cur.1 + dz;
            if nx < min_x || nx > max_x || nz < min_z || nz > max_z {
                continue;
            }
            if cur.2 < 4 {
                let (pdx, pdz) = DIRS[cur.2 as usize];
                if pdx == -dx && pdz == -dz {
                    continue;
                }
            }
            let np = (nx, y, nz);
            if Some(np) == forbid_cell {
                continue;
            }
            if np != goal
                && (hits_pin_ray(np, reserved_rays)
                    || !vctl_cell_clear(tile, np, exempt_a, exempt_b, exempt_c))
            {
                continue;
            }
            let turn_cost = if cur.2 == 4 || cur.2 == di as u8 { 0 } else { 3 };
            let ng = g + 1 + turn_cost;
            let ns: State = (nx, nz, di as u8);
            if ng < *dist.get(&ns).unwrap_or(&i32::MAX) {
                dist.insert(ns, ng);
                parent.insert(ns, cur);
                let h = (goal.0 - nx).abs() + (goal.2 - nz).abs();
                heap.push(Reverse((ng + weight * h, h, ns)));
            }
        }
    }

    let mut st = goal_state?;
    let mut rev_pts = vec![(st.0, y, st.1)];
    while let Some(&prev) = parent.get(&st) {
        st = prev;
        rev_pts.push((st.0, y, st.1));
    }
    rev_pts.reverse();
    Some(compress_waypoints(&rev_pts))
}

/// Fast single-state-per-cell `(x, z)` weighted A* for long 1000+ block open basement runs.
/// Eliminates the 4× direction state blowup and scales cleanly around arbitrary long wire walls!
#[allow(clippy::too_many_arguments)]
fn astar_2d_vctl_fast(
    tile: &Tile,
    start: Point,
    goal: Point,
    y: i32,
    init_dir: Option<Dir>,
    forbid_cell: Option<Point>,
    exempt_a: Point,
    exempt_b: Point,
    exempt_c: Point,
    reserved_rays: &[PinRay],
) -> Option<Vec<Point>> {
    if start == goal {
        return Some(vec![start]);
    }
    if !vctl_cell_clear(tile, start, exempt_a, exempt_b, exempt_c)
        || !vctl_cell_clear(tile, goal, exempt_a, exempt_b, exempt_c)
    {
        if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
            eprintln!(
                "  [fast_astar] endpoint not clear: start={start:?}(clr={}) goal={goal:?}(clr={})",
                vctl_cell_clear(tile, start, exempt_a, exempt_b, exempt_c),
                vctl_cell_clear(tile, goal, exempt_a, exempt_b, exempt_c),
            );
        }
        return None;
    }
    let ((bx0, _, bz0), (bx1, _, bz1)) = tile.build.bounds();
    let min_x = bx0.min(start.0).min(goal.0) - 64;
    let max_x = bx1.max(start.0).max(goal.0) + 64;
    let min_z = bz0.min(start.2).min(goal.2) - 64;
    let max_z = bz1.max(start.2).max(goal.2) + 64;

    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let init_dir_idx: u8 = match init_dir {
        Some(Dir::East) => 0,
        Some(Dir::West) => 1,
        Some(Dir::South) => 2,
        Some(Dir::North) => 3,
        None => 4,
    };
    type Cell = (i32, i32);
    let mut dist: HashMap<Cell, i32> = HashMap::new();
    let mut parent: HashMap<Cell, (Cell, u8)> = HashMap::new();
    let mut heap: BinaryHeap<Reverse<(i32, i32, Cell, u8)>> = BinaryHeap::new();

    let s0: Cell = (start.0, start.2);
    let h0 = (goal.0 - start.0).abs() + (goal.2 - start.2).abs();
    let weight = 3i32;
    dist.insert(s0, 0);
    heap.push(Reverse((weight * h0, h0, s0, init_dir_idx)));

    let mut expansions = 0usize;
    let mut found = false;

    while let Some(Reverse((f, h_cur, cur, cur_dir))) = heap.pop() {
        let g = f - weight * h_cur;
        if g > *dist.get(&cur).unwrap_or(&i32::MAX) {
            continue;
        }
        if cur.0 == goal.0 && cur.1 == goal.2 {
            found = true;
            break;
        }
        expansions += 1;
        if expansions > 150_000 || (expansions & 0xFFF == 0 && active_deadline_expired()) {
            if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
                eprintln!("  [fast_astar] hit expansion cap {expansions} for {start:?} -> {goal:?}");
            }
            return None;
        }
        for (di, &(dx, dz)) in DIRS.iter().enumerate() {
            let nx = cur.0 + dx;
            let nz = cur.1 + dz;
            if nx < min_x || nx > max_x || nz < min_z || nz > max_z {
                continue;
            }
            if cur_dir < 4 {
                let (pdx, pdz) = DIRS[cur_dir as usize];
                if pdx == -dx && pdz == -dz {
                    continue;
                }
            }
            let np = (nx, y, nz);
            if Some(np) == forbid_cell {
                continue;
            }
            if np != goal
                && (hits_pin_ray(np, reserved_rays)
                    || !vctl_cell_clear(tile, np, exempt_a, exempt_b, exempt_c))
            {
                continue;
            }
            let turn_cost = if cur_dir == 4 || cur_dir == di as u8 { 0 } else { 2 };
            let ng = g + 1 + turn_cost;
            let nc: Cell = (nx, nz);
            if ng < *dist.get(&nc).unwrap_or(&i32::MAX) {
                dist.insert(nc, ng);
                parent.insert(nc, (cur, di as u8));
                let h = (goal.0 - nx).abs() + (goal.2 - nz).abs();
                heap.push(Reverse((ng + weight * h, h, nc, di as u8)));
            }
        }
    }

    if !found {
        if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
            eprintln!(
                "  [fast_astar] queue empty after {expansions} expansions for {start:?} -> {goal:?} bounds=({min_x}..{max_x}, {min_z}..{max_z})"
            );
        }
        return None;
    }
    let mut cur = (goal.0, goal.2);
    let mut rev_pts = vec![(cur.0, y, cur.1)];
    while let Some(&(prev, _)) = parent.get(&cur) {
        cur = prev;
        rev_pts.push((cur.0, y, cur.1));
    }
    rev_pts.reverse();
    Some(compress_waypoints(&rev_pts))
}

/// Exact bidirectional BFS fallback in a fixed `y` plane: guaranteed to find a path around
/// arbitrary 1000-block wire walls if ANY path exists, or instantly prove disconnection!
#[allow(clippy::too_many_arguments)]
fn bidir_bfs_2d_vctl(
    tile: &Tile,
    start: Point,
    goal: Point,
    y: i32,
    init_dir: Option<Dir>,
    forbid_cell: Option<Point>,
    exempt_a: Point,
    exempt_b: Point,
    exempt_c: Point,
    reserved_rays: &[PinRay],
) -> Option<Vec<Point>> {
    use std::collections::VecDeque;
    if start == goal {
        return Some(vec![start]);
    }
    if !vctl_cell_clear(tile, start, exempt_a, exempt_b, exempt_c)
        || !vctl_cell_clear(tile, goal, exempt_a, exempt_b, exempt_c)
    {
        return None;
    }
    let ((bx0, _, bz0), (bx1, _, bz1)) = tile.build.bounds();
    let min_x = bx0.min(start.0).min(goal.0) - 96;
    let max_x = bx1.max(start.0).max(goal.0) + 96;
    let min_z = bz0.min(start.2).min(goal.2) - 96;
    let max_z = bz1.max(start.2).max(goal.2) + 96;

    const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    let forbid_first = init_dir.map(|d| {
        let (dx, dz) = d.delta();
        (start.0 - dx, start.2 - dz)
    });

    type Cell = (i32, i32);
    let s0: Cell = (start.0, start.2);
    let g0: Cell = (goal.0, goal.2);
    let mut par_f: HashMap<Cell, Cell> = HashMap::new();
    let mut par_b: HashMap<Cell, Cell> = HashMap::new();
    let mut q_f: VecDeque<Cell> = VecDeque::new();
    let mut q_b: VecDeque<Cell> = VecDeque::new();
    par_f.insert(s0, s0);
    par_b.insert(g0, g0);
    q_f.push_back(s0);
    q_b.push_back(g0);

    let mut meet: Option<Cell> = None;
    let mut steps = 0usize;
    while !q_f.is_empty() && !q_b.is_empty() && steps < 4_500_000 {
        let expand_f = q_f.len() <= q_b.len();
        let cur = if expand_f {
            q_f.pop_front().unwrap()
        } else {
            q_b.pop_front().unwrap()
        };
        steps += 1;
        if steps & 0xFFF == 0 && active_deadline_expired() {
            return None;
        }
        for &(dx, dz) in &DIRS {
            let nx = cur.0 + dx;
            let nz = cur.1 + dz;
            if nx < min_x || nx > max_x || nz < min_z || nz > max_z {
                continue;
            }
            let nc: Cell = (nx, nz);
            if expand_f && cur == s0 && Some(nc) == forbid_first {
                continue;
            }
            if !expand_f && nc == s0 && Some(cur) == forbid_first {
                continue;
            }
            let np = (nx, y, nz);
            if Some(np) == forbid_cell {
                continue;
            }
            let already = if expand_f {
                par_f.contains_key(&nc)
            } else {
                par_b.contains_key(&nc)
            };
            if already {
                continue;
            }
            if nc != s0
                && nc != g0
                && (hits_pin_ray(np, reserved_rays)
                    || !vctl_cell_clear(tile, np, exempt_a, exempt_b, exempt_c))
            {
                continue;
            }
            if expand_f {
                par_f.insert(nc, cur);
                if par_b.contains_key(&nc) {
                    meet = Some(nc);
                    break;
                }
                q_f.push_back(nc);
            } else {
                par_b.insert(nc, cur);
                if par_f.contains_key(&nc) {
                    meet = Some(nc);
                    break;
                }
                q_b.push_back(nc);
            }
        }
        if meet.is_some() {
            break;
        }
    }

    let Some(m) = meet else {
        if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
            eprintln!(
                "  [bidir_bfs] DISCONNECTED! f_vis={} b_vis={} steps={steps} {start:?} -> {goal:?}",
                par_f.len(),
                par_b.len()
            );
        }
        return None;
    };
    let mut path = Vec::new();
    let mut c = m;
    while c != s0 {
        path.push((c.0, y, c.1));
        c = par_f[&c];
    }
    path.push(start);
    path.reverse();
    let mut c2 = par_b[&m];
    while c2 != g0 {
        path.push((c2.0, y, c2.1));
        c2 = par_b[&c2];
    }
    if m != g0 {
        path.push(goal);
    }
    Some(compress_waypoints(&path))
}

fn dir_between(a: Point, b: Point) -> Option<Dir> {
    let dx = (b.0 - a.0).signum();
    let dz = (b.2 - a.2).signum();
    match (dx, dz) {
        (1, 0) => Some(Dir::East),
        (-1, 0) => Some(Dir::West),
        (0, 1) => Some(Dir::South),
        (0, -1) => Some(Dir::North),
        _ => None,
    }
}

/// Find a free 1-block-out departure cell `(x, y, z)` adjacent to `src` such that `src -> p1 -> p2`
/// is straight and clear (so `BoardRouter::path(..., first=true)` places a repeater cleanly at `p1`!).
fn find_vctl_departure(
    tile: &Tile,
    src: Point,
    on_spine: bool,
    exempt_b: Point,
    exempt_c: Point,
) -> Option<(Point, Point)> {
    let dirs = if on_spine {
        [Dir::South, Dir::North, Dir::East, Dir::West]
    } else {
        [Dir::East, Dir::South, Dir::North, Dir::West]
    };
    for dir in dirs {
        let (dx, dz) = dir.delta();
        let p1 = (src.0 + dx, src.1, src.2 + dz);
        let p2 = (src.0 + 2 * dx, src.1, src.2 + 2 * dz);
        if vctl_cell_clear(tile, p1, src, exempt_b, exempt_c)
            && vctl_cell_clear(tile, p2, src, exempt_b, exempt_c)
        {
            return Some((p1, p2));
        }
    }
    None
}

/// Find a collision-free vertical tower site `(tx, tz)` for `glow_riser_up` or `spiral_drop_down`
/// spanning `y_lo..=y_hi` that is ACTUALLY REACHABLE at height `y = anchor.1` from `anchor` via 2D BFS!
/// Falls back to scanning around `(anchor.0, fallback_z)` if `anchor`'s immediate pocket is wide open.
#[allow(clippy::too_many_arguments)]
fn find_reachable_tower_site(
    tile: &Tile,
    anchor: Point,
    y_lo: i32,
    y_hi: i32,
    is_up: bool,
    for_entry: bool,
    exempt_a: Point,
    exempt_b: Point,
    exempt_c: Point,
    reserved_rays: &[PinRay],
    fallback_z: i32,
) -> (i32, i32) {
    use std::collections::{HashSet, VecDeque};

    let cells = &tile.build.cells;
    // `glow_riser_up` is 2x1 (+ west blister at `tx - 2`, south exit at `tz + 2`), while
    // `spiral_drop_down` is 3x3 (`tx..=tx+2, tz..=tz+2`). Use exact conservative margins so
    // `glow_riser_up` fits cleanly inside narrow macro alleys without losing any isolation!
    let (x_lo, x_hi, z_lo, z_hi) = if !for_entry && is_up {
        (-3i32, 2i32, -2i32, 3i32)
    } else {
        (-4i32, 4i32, -4i32, 4i32)
    };
    let y = anchor.1;
    let site_ok = |tx: i32, tz: i32| -> bool {
        // Never place a tower right on top of or adjacent to `anchor` itself!
        if tx + x_hi >= anchor.0 - 1
            && tx + x_lo <= anchor.0 + 1
            && tz + z_hi >= anchor.2 - 1
            && tz + z_lo <= anchor.2 + 1
        {
            return false;
        }
        for dx in x_lo..=x_hi {
            for dz in z_lo..=z_hi {
                for yy in (y_lo - 2)..=(y_hi + 2) {
                    if cells.contains_key(&(tx + dx, yy, tz + dz)) {
                        return false;
                    }
                }
            }
        }
        // Reject if ANY part of the tower shaft `[tx+x_lo..=tx+x_hi] x [y_lo-1..=y_hi+1] x [tz+z_lo..=tz+z_hi]`
        // intersects any reserved PinRay (extended to `max(r.len, 14)` for the tower body so a 9x9
        // tower NEVER plugs the exit runway of a neighboring unrouted pin, while wires still turn freely!).
        for r in reserved_rays {
            if r.pin.1 < y_lo - 1 || r.pin.1 > y_hi + 1 {
                continue;
            }
            let eff_len = r.len.max(10);
            let rx0 = r.pin.0.min(r.pin.0 + r.dx * eff_len) - 1;
            let rx1 = r.pin.0.max(r.pin.0 + r.dx * eff_len) + 1;
            let rz0 = r.pin.2.min(r.pin.2 + r.dz * eff_len) - 1;
            let rz1 = r.pin.2.max(r.pin.2 + r.dz * eff_len) + 1;
            if tx + x_hi >= rx0 && tx + x_lo <= rx1 && tz + z_hi >= rz0 && tz + z_lo <= rz1 {
                return false;
            }
        }
        // Check exact `vctl_cell_clear` on every possible tower approach/departure lead cell
        // (`spiral_drop_down` occupies `tx..=tx+2, tz..=tz+2` and exits at `tz+4` -> `s2` at `tz+6`!).
        for d in 2..=6 {
            for off in -1..=2 {
                let p_in = (tx - d, if for_entry { y } else { y_lo }, tz + off);
                let p_out = (tx + off, if for_entry { y_lo } else { y }, tz + d);
                if !vctl_cell_clear(tile, p_in, exempt_a, exempt_b, exempt_c)
                    || hits_pin_ray(p_in, reserved_rays)
                    || !vctl_cell_clear(tile, p_out, exempt_a, exempt_b, exempt_c)
                    || hits_pin_ray(p_out, reserved_rays)
                {
                    return false;
                }
            }
        }
        true
    };

    // Always run exact 2D BFS from `anchor` FIRST (even for `y < 0`!) so every tower is
    // guaranteed reachable AND packed locally inside the existing board Z envelope instead of
    // marching out to ±500!
    let ((bx0, _, bz0), (bx1, _, bz1)) = tile.build.bounds();
    let min_x = bx0.min(anchor.0) - 24;
    let max_x = bx1.max(anchor.0) + 24;
    let min_z = bz0.min(anchor.2) - 24;
    let max_z = bz1.max(anchor.2) + 24;

    let mut visited: HashSet<(i32, i32)> = HashSet::new();
    let mut queue: VecDeque<(i32, i32)> = VecDeque::new();
    visited.insert((anchor.0, anchor.2));
    queue.push_back((anchor.0, anchor.2));

    while let Some((cx, cz)) = queue.pop_front() {
        if visited.len() > 40_000 {
            break;
        }
        // Test exact tower origins `(tx, tz)` whose actual approach cell (`e1_in2 = (tx - 4, tz + 1)`
        // for `for_entry=true`, or `ep2_s2 = (tx, tz + 4)` / `(tx + 1, tz + 4)` for `for_entry=false`)
        // IS `(cx, cz)` — mathematically guaranteeing 2D reachability from `anchor`!
        let candidates: [(i32, i32); 2] = if for_entry {
            [(cx + 4, cz - 1), (cx + 4, cz)]
        } else {
            [(cx, cz - 4), (cx - 1, cz - 4)]
        };
        if visited.len() < 4_096 || ((cx - anchor.0).abs() % 2 == 0 && (cz - anchor.2).abs() % 2 == 0) {
            for (tx, tz) in candidates {
                if site_ok(tx, tz) {
                    return (tx, tz);
                }
            }
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let nx = cx + dx;
            let nz = cz + dz;
            if nx < min_x || nx > max_x || nz < min_z || nz > max_z {
                continue;
            }
            if !visited.insert((nx, nz)) {
                continue;
            }
            let np = (nx, y, nz);
            if !hits_pin_ray(np, reserved_rays)
                && vctl_cell_clear(tile, np, exempt_a, exempt_b, exempt_c)
            {
                queue.push_back((nx, nz));
            }
        }
    }

    for r in (0..=160).step_by(2) {
        for dx in [0, r, -r] {
            if site_ok(anchor.0 + dx, fallback_z) {
                return (anchor.0 + dx, fallback_z);
            }
        }
    }
    (anchor.0, fallback_z)
}

fn compress_waypoints(pts: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(pts.len());
    for &p in pts {
        if out.last().copied() == Some(p) {
            continue;
        }
        if out.len() >= 2 {
            let a = out[out.len() - 2];
            let b = out[out.len() - 1];
            if (a.0 == b.0 && b.0 == p.0) || (a.2 == b.2 && b.2 == p.2) {
                *out.last_mut().unwrap() = p;
                continue;
            }
        }
        out.push(p);
    }
    out
}

/// Route a 1-bit net from `src` to `final_pt` (approaching `final_pt` along `entry_dir` with `last = true`)
/// via 2D A* when on the same plane, or via local reachable drop/rise towers through a shared
/// under-board basement plane (handling enclosed pins, interior under-macro pins, and arbitrary `ΔY`!).
#[allow(clippy::too_many_arguments)]
fn route_vctl_2d_or_basement(
    router: &mut BoardRouter,
    name: &str,
    src: Point,
    final_pt: Point,
    entry_dir: Dir,
    dst_is_lever: bool,
    on_spine: bool,
    reserved_pins: &[PinRay],
    ctl_z_cursor: &mut i32,
    neg_z_cursors: &mut (i32, i32),
    basement_y: &mut i32,
) -> Result<(), HdlError> {
    let (ex, ez) = entry_dir.delta();
    let approach1 = (final_pt.0 - ex, final_pt.1, final_pt.2 - ez);
    let approach2 = (final_pt.0 - 2 * ex, final_pt.1, final_pt.2 - 2 * ez);
    let exempt_c = if dst_is_lever {
        final_pt
    } else {
        (final_pt.0 + ex, final_pt.1, final_pt.2 + ez)
    };

    if src.1 == final_pt.1
        && vctl_cell_clear(&router.tile, approach1, src, final_pt, exempt_c)
    {
        if let Some((p1, p2)) =
            find_vctl_departure(&router.tile, src, on_spine, final_pt, exempt_c)
        {
            if let Some(mid) = astar_2d_vctl(
                &router.tile,
                p2,
                approach2,
                src.1,
                dir_between(src, p1),
                Some(approach1),
                src,
                final_pt,
                exempt_c,
                reserved_pins,
            ) {
                let mut raw = vec![src, p1];
                raw.extend(mid);
                raw.push(approach1);
                raw.push(final_pt);
                let wps = compress_waypoints(&raw);
                router.path(name, &wps, true, true)?;
                return Ok(());
            }
        }
    }

    let (p1, p2) = find_vctl_departure(&router.tile, src, on_spine, final_pt, exempt_c)
        .ok_or_else(|| err(format!("vctl {name}: no clear departure from {src:?}")))?;
    let z_t1 = if src.1 < 0 {
        if src.2 < 0 {
            let z = neg_z_cursors.0;
            neg_z_cursors.0 -= 10;
            z
        } else {
            let z = neg_z_cursors.1;
            neg_z_cursors.1 += 10;
            z
        }
    } else {
        let z = *ctl_z_cursor;
        *ctl_z_cursor += 10;
        z
    };
    let z_t2 = if final_pt.1 < 0 {
        if final_pt.2 < 0 {
            let z = neg_z_cursors.0;
            neg_z_cursors.0 -= 10;
            z
        } else {
            let z = neg_z_cursors.1;
            neg_z_cursors.1 += 10;
            z
        }
    } else {
        let z = *ctl_z_cursor;
        *ctl_z_cursor += 10;
        z
    };

    // Keep `route_vctl_2d_or_basement` (used for `vfan_*_feed` and small boards) in the top
    // 2 basement planes (`base_y_b`, `base_y_b - 3`), leaving deeper planes completely clear!
    let base_y_b = (*basement_y).min(src.1.min(final_pt.1) - 4);
    let slot = (neg_z_cursors.1 - neg_z_cursors.0 + *ctl_z_cursor).rem_euclid(20) / 10;
    let mut y_b = base_y_b - (slot % 2) * 3;

    let (tx1, tz1, tx2, tz2) = loop {
        check_active_deadline("vertical control basement plane search")?;
        let (t1x, t1z) = find_reachable_tower_site(
            &router.tile,
            p2,
            y_b.min(src.1),
            y_b.max(src.1),
            y_b > src.1,
            true,
            src,
            final_pt,
            exempt_c,
            reserved_pins,
            z_t1,
        );
        let mut t2 = find_reachable_tower_site(
            &router.tile,
            approach2,
            y_b.min(final_pt.1),
            y_b.max(final_pt.1),
            final_pt.1 > y_b,
            false,
            src,
            final_pt,
            exempt_c,
            reserved_pins,
            z_t2,
        );
        if (t2.0 - t1x).abs() < 10 && (t2.1 - t1z).abs() < 10 {
            t2 = (t1x + 12, z_t2);
        }
        // Probe exact tower entry/exit offsets (`spiral_drop_down` exits at `(t1x, y_b, t1z + 2)`..`+4`,
        // `glow_riser_up` enters at `(t2.0 - 2..=t2.0 - 4, y_b, t2.1)`).
        if astar_2d_vctl(
            &router.tile,
            (t1x, y_b, t1z + 4),
            (t2.0 - 4, y_b, t2.1),
            y_b,
            Some(Dir::South),
            None,
            (t1x, y_b, t1z),
            (t2.0, y_b, t2.1),
            (t2.0 - 1, y_b, t2.1),
            &[],
        )
        .is_some()
        {
            break (t1x, t1z, t2.0, t2.1);
        }
        y_b -= 4;
        if y_b < -120 {
            return Err(err(format!("vctl {name}: exhausted basement planes")));
        }
    };

    let ep1 = if y_b > src.1 {
        router.glow_riser_up(&format!("{name}_b1"), tx1, tz1, src.1, y_b, Dir::West, Dir::South)?
    } else {
        router.spiral_drop_down(&format!("{name}_b1"), tx1, tz1, src.1, y_b, Dir::West, Dir::South)?
    };
    let ep2 = if final_pt.1 > y_b {
        router.glow_riser_up(&format!("{name}_b2"), tx2, tz2, y_b, final_pt.1, Dir::West, Dir::South)?
    } else {
        router.spiral_drop_down(&format!("{name}_b2"), tx2, tz2, y_b, final_pt.1, Dir::West, Dir::South)?
    };

    // Leg 1: `src` -> `ep1.entry - (1,0,0)` at `y = src.1` (entering straight East via `e1_in2 -> e1_in1`)
    let e1_in1 = (ep1.entry.0 - 1, src.1, ep1.entry.2);
    let e1_in2 = (ep1.entry.0 - 2, src.1, ep1.entry.2);
    let leg1 = astar_2d_vctl(
        &router.tile,
        p2,
        e1_in2,
        src.1,
        dir_between(src, p1),
        Some(e1_in1),
        p2,
        e1_in2,
        e1_in2,
        reserved_pins,
    )
    .ok_or_else(|| err(format!("vctl {name}: 2D A* leg1 {src:?} -> {e1_in2:?} failed")))?;
    let mut raw1 = vec![src, p1];
    raw1.extend(leg1);
    raw1.push(e1_in1);
    let w1 = compress_waypoints(&raw1);
    let t1 = router.path(&format!("{name}_l1"), &w1, true, true)?;

    // Leg 2: `ep1.exit` (South) -> `ep2.entry - (1,0,0)` (East) in basement `y = y_b`.
    let ep1_s1 = (ep1.exit.0, y_b, ep1.exit.2 + 1);
    let ep1_s2 = (ep1.exit.0, y_b, ep1.exit.2 + 2);
    let e2_in1 = (ep2.entry.0 - 1, y_b, ep2.entry.2);
    let e2_in2 = (ep2.entry.0 - 2, y_b, ep2.entry.2);
    let leg2 = match astar_2d_vctl(
        &router.tile,
        ep1_s2,
        e2_in2,
        y_b,
        Some(Dir::South),
        Some(e2_in1),
        ep1_s2,
        e2_in2,
        e2_in2,
        &[],
    ) {
        Some(path) => path,
        None => {
            *basement_y = y_b - 4;
            return Err(err(format!("vctl {name}: basement leg2 {y_b} failed")));
        }
    };
    let mut raw2 = vec![ep1.exit, ep1_s1];
    raw2.extend(leg2);
    raw2.push(e2_in1);
    let w2 = compress_waypoints(&raw2);
    let t2 = router.path(&format!("{name}_l2"), &w2, true, true)?;

    // Leg 3: `ep2.exit` (South) -> `final_pt` (`entry_dir`) at `y = final_pt.1`
    let ep2_s1 = (ep2.exit.0, final_pt.1, ep2.exit.2 + 1);
    let ep2_s2 = (ep2.exit.0, final_pt.1, ep2.exit.2 + 2);
    let leg3 = astar_2d_vctl(
        &router.tile,
        ep2_s2,
        approach2,
        final_pt.1,
        Some(Dir::South),
        Some(approach1),
        ep2_s2,
        final_pt,
        exempt_c,
        reserved_pins,
    )
    .ok_or_else(|| {
        let mut blockers = Vec::new();
        for dx in -1..=1 {
            for dy in -2..=1 {
                for dz in -1..=1 {
                    let q = (approach2.0 + dx, approach2.1 + dy, approach2.2 + dz);
                    if let Some(st) = router.tile.build.cells.get(&q) {
                        blockers.push(format!("{q:?}={st}"));
                    }
                }
            }
        }
        err(format!(
            "vctl {name}: 2D A* leg3 ep2_s2={ep2_s2:?}(clr={}) -> approach2={approach2:?}(clr={}) blockers={blockers:?} (final={final_pt:?}, entry={entry_dir:?}) failed",
            vctl_cell_clear(&router.tile, ep2_s2, ep2.exit, final_pt, exempt_c),
            vctl_cell_clear(&router.tile, approach2, ep2.exit, final_pt, exempt_c),
        ))
    })?;
    let mut raw3 = vec![ep2.exit, ep2_s1];
    raw3.extend(leg3);
    raw3.push(approach1);
    raw3.push(final_pt);
    let w3 = compress_waypoints(&raw3);
    let t3 = router.path(&format!("{name}_l3"), &w3, true, true)?;

    router.timing.record(NetTiming::new(
        name,
        t1.repeaters + ep1.repeaters + t2.repeaters + ep2.repeaters + t3.repeaters,
        0,
        t1.length + t2.length + t3.length,
        t1.delay_gt + ep1.delay_gt + t2.delay_gt + ep2.delay_gt + t3.delay_gt,
    ));
    Ok(())
}

/// Smart single-bit `VerticalControl` router: tries the fast deterministic perimeter corridor
/// first (when voxel-clear and standard West-entry), and seamlessly upgrades to exact voxel-aware
/// 2D A* + vertical tower / under-board basement routing for interior, north/south/east-facing,
/// or negative-Y control pins!
#[allow(clippy::too_many_arguments)]
fn route_vctl_single_smart(
    router: &mut BoardRouter,
    name: &str,
    src: Point,
    dst: Point,
    src_aabb: (Point, Point),
    all_aabbs: &[(Point, Point)],
    reserved_pins: &[PinRay],
    ctl_z_cursor: &mut i32,
    neg_z_cursors: &mut (i32, i32),
    used_stub_xs: &mut Vec<i32>,
    crossings: &[PlannedCrossing],
    on_spine: bool,
    basement_y: &mut i32,
) -> Result<(), HdlError> {
    let dst_info = infer_input_info(&router.tile, &[dst]);
    let (ex, ez) = dst_info.entry_dir.delta();
    let (final_pt, dst_is_lever) = if dst_info.multi_reader_floor {
        if router
            .tile
            .build
            .cells
            .get(&dst)
            .is_some_and(|s| s.starts_with("minecraft:lever"))
        {
            router.replace(dst, DUST)?;
            router
                .tile
                .build
                .labels
                .insert(dst, format!("{name}_pin"));
        }
        ((dst.0 - ex, dst.1, dst.2 - ez), false)
    } else {
        (dst, true)
    };

    // Fast path: preserve exact `route_single_bit_vertical` geometry for standard West-facing
    // single-pin drops/rises when the entire planned path is 100% voxel-clear!
    if !on_spine && dst_info.entry_dir == Dir::East && src.1 != final_pt.1 {
        let z_lane = *ctl_z_cursor;
        let out_z_lo = src.2.min(z_lane);
        let out_z_hi = src.2.max(z_lane);
        let mut x_out = (src.0 + 3).max(src_aabb.1 .0 + 3);
        while used_stub_xs.iter().any(|&u| (u - x_out).abs() < 3)
            || crossings.iter().any(|c| (c.cx - x_out).abs() <= 14)
            || all_aabbs.iter().any(|a| {
                x_out >= a.0 .0 - 2
                    && x_out <= a.1 .0 + 2
                    && src.1 >= a.0 .1 - 1
                    && src.1 <= a.1 .1 + 1
                    && out_z_hi >= a.0 .2 - 2
                    && out_z_lo <= a.1 .2 + 2
            })
        {
            x_out += 1;
        }
        let tx = x_out + 4;
        let in_z_lo = final_pt.2.min(z_lane + 8);
        let in_z_hi = final_pt.2.max(z_lane + 8);
        let mut x_in = final_pt.0 - 3;
        while used_stub_xs.iter().any(|&u| (u - x_in).abs() < 3)
            || crossings.iter().any(|c| {
                final_pt.1 >= c.y_base - 1
                    && final_pt.1 <= c.y_base + 2 * (c.x_width.max(c.z_width) as i32) + 2
                    && (c.cx - x_in).abs() <= 14
            })
            || (x_in >= tx - 3 && x_in <= tx + 5)
            || all_aabbs.iter().any(|a| {
                x_in >= a.0 .0 - 2
                    && x_in <= a.1 .0 + 2
                    && final_pt.1 >= a.0 .1 - 1
                    && final_pt.1 <= a.1 .1 + 1
                    && in_z_hi >= a.0 .2 - 2
                    && in_z_lo <= a.1 .2 + 2
            })
        {
            x_in -= 1;
        }
        let hi_probe = vec![src, (x_out, src.1, src.2), (x_out, src.1, z_lane)];
        let z_ret_probe = z_lane + 6;
        let mut lo_probe = vec![(x_in, final_pt.1, z_ret_probe)];
        if x_in < final_pt.0 - 3 && final_pt.2 + 3 < z_ret_probe {
            lo_probe.push((x_in, final_pt.1, final_pt.2 + 3));
            lo_probe.push((final_pt.0 - 3, final_pt.1, final_pt.2 + 3));
            lo_probe.push((final_pt.0 - 3, final_pt.1, final_pt.2));
        } else {
            lo_probe.push((x_in, final_pt.1, final_pt.2));
        }
        lo_probe.push(final_pt);
        if vctl_path_clear(&router.tile, &hi_probe, false, src, final_pt, dst, reserved_pins)
            && vctl_path_clear(
                &router.tile,
                &lo_probe,
                dst_is_lever,
                src,
                final_pt,
                dst,
                reserved_pins,
            )
        {
            return route_single_bit_vertical(
                router,
                name,
                src,
                final_pt,
                src_aabb,
                all_aabbs,
                ctl_z_cursor,
                used_stub_xs,
                crossings,
                dst_is_lever,
            );
        }
    }

    // Unified voxel-aware 2D A* / local-pocket basement router (handles same-Y, different-Y,
    // enclosed pins, and interior under-macro pins with zero orphan towers!).
    route_vctl_2d_or_basement(
        router,
        name,
        src,
        final_pt,
        dst_info.entry_dir,
        dst_is_lever,
        on_spine,
        reserved_pins,
        ctl_z_cursor,
        neg_z_cursors,
        basement_y,
    )
}

fn push_dedup(pts: &mut Vec<Point>, p: Point) {
    if pts.last().copied() != Some(p) {
        pts.push(p);
    }
}

// ============================================================================
// 5. Objective-Driven Candidate Selection
// ============================================================================

fn select_best_candidate(
    candidates: &[EvaluatedCandidate],
    objective: PlanObjective,
    datapath_search: bool,
) -> Result<usize, HdlError> {
    // Strictly require 0-DRC candidates — never silently return a dirty board!
    let eligible: Vec<usize> = (0..candidates.len())
        .filter(|&i| candidates[i].summary.valid_drc)
        .collect();
    if eligible.is_empty() {
        return Err(err("select_best_candidate: no legal (0-DRC) candidates available"));
    }

    if eligible.len() == 1 {
        return Ok(eligible[0]);
    }

    let best = match objective {
        PlanObjective::Speed => *eligible
            .iter()
            .min_by_key(|&&i| {
                let s = &candidates[i].summary;
                (s.max_bus_delay_gt, s.weighted_hpwl, s.blocks, s.volume)
            })
            .unwrap(),
        PlanObjective::Compact => *eligible
            .iter()
            .min_by_key(|&&i| {
                let s = &candidates[i].summary;
                (s.volume, s.blocks, s.max_bus_delay_gt, s.weighted_hpwl)
            })
            .unwrap(),
        PlanObjective::Balanced => {
            // Relative costs keep units comparable. Use a bounded fraction for
            // detours so a single zero-jog layout cannot dominate the score.
            let min_radius = eligible.iter()
                .map(|&i| candidates[i].summary.logic_radius.max(1.))
                .fold(f64::INFINITY, f64::min);
            let max_density = eligible.iter()
                .map(|&i| candidates[i].summary.logic_density)
                .fold(0.0, f64::max);
            let min_delay = eligible
                .iter()
                .map(|&i| candidates[i].summary.max_bus_delay_gt.max(1))
                .min()
                .unwrap_or(1) as f64;
            let min_hpwl = eligible
                .iter()
                .map(|&i| candidates[i].summary.weighted_hpwl.max(1))
                .min()
                .unwrap_or(1) as f64;
            let min_vol = eligible
                .iter()
                .map(|&i| candidates[i].summary.volume.max(1))
                .min()
                .unwrap_or(1) as f64;

            *eligible
                .iter()
                .min_by(|&&a, &&b| {
                    let score = |i: usize| {
                        let s = &candidates[i].summary;
                        let dr = (s.max_bus_delay_gt.max(1) as f64) / min_delay;
                        let hr = (s.weighted_hpwl.max(1) as f64) / min_hpwl;
                        let vr = (s.volume.max(1) as f64) / min_vol;
                        if !datapath_search {
                            return 0.45 * dr + 0.25 * hr + 0.30 * vr;
                        }
                        let rr = s.logic_radius.max(1.) / min_radius;
                        let jog = s.lane_jog as f64 / min_hpwl;
                        let misaligned = 1. - s.aligned_bits as f64 / candidates[i].routed_bits.max(1) as f64;
                        let area = if max_density > 0. { max_density / s.logic_density } else { 1. };
                        0.30 * dr + 0.15 * hr + 0.10 * vr + 0.15 * rr + 0.15 * area + 0.10 * jog + 0.05 * misaligned
                    };
                    score(a).total_cmp(&score(b))
                })
                .unwrap()
        }
    };
    Ok(best)
}

// Keep FLOOR referenced cleanly for future floor-aware helpers.
const _: &str = FLOOR;
const _: fn(&str) -> String = repeater;
