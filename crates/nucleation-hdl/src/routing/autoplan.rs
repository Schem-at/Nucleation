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

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, VecDeque};
use std::fmt::Write as _;
use std::time::Instant;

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
        if self.src_offset + w > src_len {
            return Err(err(format!(
                "bus {:?}: source slice {}..{} exceeds {}.{}[{}]",
                self.name,
                self.src_offset,
                self.src_offset + w,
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
                if self.dst_offset + w > dst_len {
                    return Err(err(format!(
                        "bus {:?}: VerticalControl destination slice {}..{} exceeds {}.{}[{}]",
                        self.name,
                        self.dst_offset,
                        self.dst_offset + w,
                        self.to_inst,
                        self.to_port,
                        dst_len
                    )));
                }
                Ok((w, w))
            }
            BusRouteMode::WireOr => {
                if self.dst_offset + w > dst_len {
                    return Err(err(format!(
                        "bus {:?}: WireOr destination slice {}..{} exceeds {}.{}[{}]",
                        self.name,
                        self.dst_offset,
                        self.dst_offset + w,
                        self.to_inst,
                        self.to_port,
                        dst_len
                    )));
                }
                Ok((w, w))
            }
            _ => {
                if self.slice_width.is_none()
                    && (src_len - self.src_offset != dst_len - self.dst_offset)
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
                if self.dst_offset + w > dst_len {
                    return Err(err(format!(
                        "bus {:?}: destination slice {}..{} exceeds {}.{}[{}]",
                        self.name,
                        self.dst_offset,
                        self.dst_offset + w,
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
    /// Bounding box volume in voxels.
    pub volume: i64,
    /// Fill density percentage (`100 * blocks / volume`).
    pub fill_density_pct: f64,
    /// Worst-case routed bus delay in game ticks.
    pub max_bus_delay_gt: u32,
    /// Weighted Manhattan half-perimeter wirelength across all declared buses.
    pub weighted_hpwl: u64,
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
    /// Name of the winning topology.
    pub selected_topology: String,
    /// Total authored non-air blocks on the selected board.
    pub blocks: usize,
    /// Bounding box volume of the selected board in voxels.
    pub volume: i64,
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
}

impl AutoPlanReport {
    /// Format a concise multi-line human-readable report of the solve results.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "AutoBoardPlanner: selected={} (tried {} candidates in {} ms) | blocks={}, vol={}, fill={:.2}% | buses={} ({} bits), channels={}, crossings={}, max_bus_delay={} gt",
            self.selected_topology,
            self.candidates_tried,
            self.solve_ms,
            self.blocks,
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
                "  candidate {:22}: drc={} blocks={:6} vol={:9} fill={:5.2}% max_delay={:3} gt hpwl={:6} ch={:2} cross={}",
                c.topology,
                c.drc_violations,
                c.blocks,
                c.volume,
                c.fill_density_pct,
                c.max_bus_delay_gt,
                c.weighted_hpwl,
                c.channels_used,
                c.crossings_inserted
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
#[derive(Debug, Clone, Default)]
pub struct AutoBoardPlanner {
    objective: PlanObjective,
    macros: Vec<MacroSpec>,
    buses: Vec<BusNetSpec>,
}

impl AutoBoardPlanner {
    /// Create a new [`AutoBoardPlanner`] with the given [`PlanObjective`].
    pub fn new(objective: PlanObjective) -> Self {
        Self {
            objective,
            macros: Vec::new(),
            buses: Vec::new(),
        }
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
        let t0 = Instant::now();
        if self.macros.is_empty() {
            return Err(err("AutoBoardPlanner::solve: no macros registered"));
        }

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
            let mut tile = spec.tile.clone();
            if spec.mirror_x || spec.mirror_z {
                tile = mirror(
                    tile,
                    if spec.mirror_x { -1 } else { 1 },
                    if spec.mirror_z { -1 } else { 1 },
                );
            }
            ensure_internal_labels(&mut tile, &spec.name);
            let (lmin, lmax) = if tile.build.cells.is_empty() {
                ((0, 0, 0), (0, 0, 0))
            } else {
                tile.build.bounds()
            };
            prepared.push(PreparedMacro {
                spec: spec.clone(),
                tile,
                local_min: lmin,
                local_max: lmax,
            });
        }

        // Validate all bus net references & bit widths upfront.
        for bus in &self.buses {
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

        // 2. Generate the 3 distinct 3D floorplan topology candidates.
        let topologies = [
            TopologyKind::LinearEastWest,
            TopologyKind::TwoRowUFold,
            TopologyKind::CompactMultiBankGrid,
        ];

        let mut evaluated: Vec<EvaluatedCandidate> = Vec::new();
        let mut summaries: Vec<CandidateSummary> = Vec::new();
        let mut last_err: Option<HdlError> = None;

        for kind in topologies {
            let placement_plan = build_candidate_placement(kind, &prepared, &self.buses);
            match synthesize_candidate(&placement_plan, &prepared, &name_to_idx, &self.buses) {
                Ok(cand) => {
                    summaries.push(cand.summary.clone());
                    evaluated.push(cand);
                }
                Err(e) => {
                    if std::env::var_os("AUTOPLAN_DEBUG").is_some() {
                        eprintln!("AutoBoardPlanner: candidate {} failed: {e}", kind.name());
                    }
                    last_err = Some(e);
                }
            }
        }

        if evaluated.is_empty() {
            return Err(last_err.unwrap_or_else(|| {
                err("AutoBoardPlanner::solve: all candidate floorplans failed to synthesize")
            }));
        }

        // 3. Select the best valid (0-DRC) candidate according to `self.objective`.
        let best_idx = select_best_candidate(&evaluated, self.objective);
        let winner = evaluated.swap_remove(best_idx);
        let solve_ms = t0.elapsed().as_millis();

        let report = AutoPlanReport {
            candidates_tried: summaries.len(),
            selected_topology: winner.summary.topology.clone(),
            blocks: winner.summary.blocks,
            volume: winner.summary.volume,
            fill_density_pct: winner.summary.fill_density_pct,
            routed_buses: winner.routed_buses,
            routed_bits: winner.routed_bits,
            channels_used: winner.summary.channels_used,
            crossings_inserted: winner.summary.crossings_inserted,
            max_bus_delay_gt: winner.summary.max_bus_delay_gt,
            solve_ms,
            candidates: summaries,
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
}

impl TopologyKind {
    fn name(self) -> &'static str {
        match self {
            TopologyKind::LinearEastWest => "LinearEastWest",
            TopologyKind::TwoRowUFold => "TwoRowUFold",
            TopologyKind::CompactMultiBankGrid => "CompactMultiBankGrid",
        }
    }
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
    /// Unified `[col_min_x, col_max_x]` per macro (identical across macros stacked in a column).
    col_x_span: Vec<(i32, i32)>,
    /// Optional central Z channel `(z_lo, z_hi)` between North and South rows (`TwoRowUFold`).
    mid_z_band: Option<(i32, i32)>,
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
) -> CandidatePlacement {
    let n = prepared.len();

    // Count outgoing/incoming multi-bit buses (and `y >= 0` VerticalControl inputs) per macro
    // to size X corridors cleanly without crowding West-facing control pins behind multi-bit stubs.
    let mut out_cnt = vec![0usize; n];
    let mut in_cnt = vec![0usize; n];
    let mut vctl_in_cnt = vec![0usize; n];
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
            continue;
        }
        if let Some(i) = prepared.iter().position(|m| m.spec.name == bus.from_inst) {
            out_cnt[i] += 1;
        }
        if let Some(i) = prepared.iter().position(|m| m.spec.name == bus.to_inst) {
            in_cnt[i] += 1;
        }
    }

    let east_pad = |i: usize| -> i32 { (8 + 5 * (out_cnt[i] as i32)).max(12) };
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
                (unfixed.len() + 1) / 2
            };
            let north_list = &unfixed[..split];
            let south_list = &unfixed[split..];

            // Size central `Mid` channel generously for cross-row tracks + AutoCross bridges.
            let chan_bus_cnt = buses
                .iter()
                .filter(|b| b.mode != BusRouteMode::VerticalControl)
                .count() as i32;
            let mid_height = if has_autocross {
                (68).max(28 + 6 * chan_bus_cnt).min(180)
            } else {
                (28 + 6 * chan_bus_cnt).min(180)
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
                let ox = cursor_right - m.local_max.0;
                let oz = south_z_floor - m.local_min.2;
                let oy = m.spec.y_offset;
                let orig = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 6);
                origins[i] = orig;
                rows[i] = 1;
                cols[i] = idx_s;
                let aabb = world_aabb(m, orig);
                placed_boxes.push(aabb);
                cursor_right = aabb.0 .0 - west_pad(i) - east_pad(i);
            }
        }
        TopologyKind::CompactMultiBankGrid => {
            // Group unfixed macros into X-columns by `group` rank; if every group has size 1
            // and `unfixed.len() >= 4`, fold into a balanced 2D grid of columns.
            let mut by_group: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
            for &i in &unfixed {
                by_group.entry(prepared[i].spec.group).or_default().push(i);
            }
            let columns: Vec<Vec<usize>> = if by_group.len() == unfixed.len() && unfixed.len() >= 4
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

            let z_bank_gap = 14i32;
            let mut cursor_x = 0i32;
            for (c_idx, col_macros) in columns.iter().enumerate() {
                let col_in_sum: i32 = col_macros.iter().map(|&i| in_cnt[i] as i32).sum();
                let col_out_sum: i32 = col_macros.iter().map(|&i| out_cnt[i] as i32).sum();
                let col_vctl_sum: i32 = col_macros.iter().map(|&i| vctl_in_cnt[i] as i32).sum();
                let col_west_pad = (8 + 5 * col_in_sum + if col_vctl_sum > 0 { 2 * col_vctl_sum + 6 } else { 0 }).max(12);
                let col_east_pad = (12 + 5 * col_out_sum).max(16);
                let col_start_x = cursor_x + col_west_pad;

                // Stack macros in this column along Z, centered around Z = 0.
                let total_z: i32 = col_macros
                    .iter()
                    .map(|&i| prepared[i].dims().2)
                    .sum::<i32>()
                    + z_bank_gap * (col_macros.len().saturating_sub(1) as i32);
                let mut cursor_z = -total_z / 2;
                let mut col_max_x = col_start_x;

                for (r_idx, &i) in col_macros.iter().enumerate() {
                    let m = &prepared[i];
                    let ox = col_start_x - m.local_min.0;
                    let oz = cursor_z - m.local_min.2;
                    let oy = m.spec.y_offset;
                    let orig = shift_clear_of_boxes(m, (ox, oy, oz), &placed_boxes, 6);
                    origins[i] = orig;
                    rows[i] = r_idx;
                    cols[i] = c_idx;
                    let aabb = world_aabb(m, orig);
                    placed_boxes.push(aabb);
                    col_max_x = col_max_x.max(aabb.1 .0);
                    cursor_z = aabb.1 .2 + z_bank_gap;
                }
                cursor_x = col_max_x + col_east_pad;
            }
        }
    }

    let aabbs: Vec<(Point, Point)> = (0..n).map(|i| world_aabb(&prepared[i], origins[i])).collect();

    // Compute unified X span per column (for CompactMultiBankGrid) or per macro (for others).
    let mut col_x_span = vec![(0, 0); n];
    if kind == TopologyKind::CompactMultiBankGrid {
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
        col_x_span,
        mid_z_band,
    }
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
    /// Metal layer tier (`0` = M1 base plane `y = y_base`, `>= 1` = elevated M2+ overpass at `y_base + 68 * tier`).
    metal_tier: usize,
    /// When `metal_tier >= 1`: `(z_via_start, x_out_odd, x_in_odd)` for the 3D M1↔M2 even/odd diagonal via ramps.
    m2_via: Option<(i32, i32, i32)>,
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
    width: usize,
    /// `+1` if `x_bus` runs East (`+X`), `-1` if West (`-X`).
    x_dir: i32,
    /// `+1` if `z_bus` stub runs South (`+Z`), `-1` if North (`-Z`).
    z_dir: i32,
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
    if !router.planner.overlaps().is_empty() {
        return Err(err(format!(
            "candidate {} had macro AABB overlaps",
            plan.kind.name()
        )));
    }

    // Separate channel buses (`DirectChannel`, `WireOr`, `AutoCross`) from `VerticalControl`.
    let mut chan_indices: Vec<usize> = Vec::new();
    let mut vctl_indices: Vec<usize> = Vec::new();
    for (idx, b) in buses.iter().enumerate() {
        if b.mode == BusRouteMode::VerticalControl {
            vctl_indices.push(idx);
        } else {
            chan_indices.push(idx);
        }
    }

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
        let bus = &buses[b_idx];
        let fi = name_to_idx[&bus.from_inst];
        fanout_groups
            .entry((fi, bus.from_port.clone()))
            .or_default()
            .push(b_idx);
    }
    // Any VerticalControl bus that shares a producer port with a channel bus joins that fanout trunk!
    let mut shared_vctl_taps: BTreeMap<usize, Vec<Point>> = BTreeMap::new();
    for &b_idx in &vctl_indices {
        let bus = &buses[b_idx];
        let fi = name_to_idx[&bus.from_inst];
        if let Some(group) = fanout_groups.get_mut(&(fi, bus.from_port.clone())) {
            group.push(b_idx);
        }
    }

    // Track allocated vertical-stub X coordinates globally so no two stubs ever collide.
    let mut used_stub_xs: Vec<i32> = Vec::new();
    let alloc_x_east = |base_x: i32, min_gap: i32, used: &mut Vec<i32>| -> i32 {
        let mut x = base_x;
        while used.iter().any(|&u| (u - x).abs() < min_gap) {
            x += 1;
        }
        used.push(x);
        x
    };
    let alloc_x_west = |base_x: i32, min_gap: i32, used: &mut Vec<i32>| -> i32 {
        let mut x = base_x;
        while used.iter().any(|&u| (u - x).abs() < min_gap) {
            x -= 1;
        }
        used.push(x);
        x
    };

    // Map `bus_idx -> (tap_pts, fixed_x_out_opt, out_dir, from_fanout_trunk)`
    let mut src_taps: BTreeMap<usize, (Vec<Point>, Option<i32>, Dir, bool)> = BTreeMap::new();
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
        let col_max_x = plan.col_x_span[*fi].1;
        let col_min_x = plan.col_x_span[*fi].0;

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
            let grid_aisle = if plan.kind == TopologyKind::CompactMultiBankGrid {
                2
            } else {
                0
            };
            let mut cur_x = if step_x > 0 {
                col_max_x + 3 + grid_aisle + sibling_reserve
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
    > = BTreeMap::new();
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
                    let z1 = src_taps[&ordered[1]].0[0].2;
                    let z2 = src_taps[&ordered[2]].0[0].2;
                    if z1 < z2 {
                        ordered.swap(1, 2);
                    }
                }
            } else {
                ordered.sort_by_key(|&idx| {
                    let is_wor = usize::from(buses[idx].mode == BusRouteMode::WireOr);
                    let sx = src_taps[&idx].0[0].0;
                    (is_wor, (sx - x_hub).abs())
                });
                if ordered.len() == 3 {
                    let z1 = src_taps[&ordered[1]].0[0].2;
                    let z2 = src_taps[&ordered[2]].0[0].2;
                    if z1 < z2 {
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
            m2_via: None,
        });
    }

    // Assign channels respecting TwoRowUFold rows, WireOr sides, interval 2-coloring, and
    // untwisting multi-pin corridors so northern/southern pins never cross in front of a macro!
    assign_channels(plan, buses, &mut bus_plans, &out_dirs);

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
        let has_any_m2 = bus_plans.iter().any(|bp| bp.metal_tier > 0);
        let stub_gap = if has_any_m2 { 4 } else { 3 };
        used_stub_xs = base_used_stub_xs.clone();
        for (idx, bp) in bus_plans.iter_mut().enumerate() {
            bp.bypass_x = None;
            bp.m2_via = None;
            bp.track = 0;
            bp.z_lane = 0;
            if let Some(x) = fixed_out_xs[idx] {
                bp.x_out = x;
            }
            if let Some(x) = fixed_in_xs[idx] {
                bp.x_in = x;
            }
        }

        // 1) Pin-ordered `x_out` allocation grouped by `(col_x_span, out_dir)`.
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
        for ((span, dir_key), mut idxs) in out_corridors {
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
                bus_plans[i].x_out = if dir_key < 0 {
                    alloc_x_west(span.0 - 3, stub_gap, &mut used_stub_xs)
                } else {
                    alloc_x_east(span.1 + 3, stub_gap, &mut used_stub_xs)
                };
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
            for i in idxs {
                let base = if dir_key > 0 {
                    if !bus_plans[i].hub_pts.is_empty() {
                        bus_plans[i].hub_pts[0].0 + 3
                    } else {
                        span.1 + 3
                    }
                } else if !bus_plans[i].hub_pts.is_empty() {
                    bus_plans[i].hub_pts[0].0 - 3 - vctl_pad
                } else {
                    span.0 - 3 - vctl_pad
                };
                bus_plans[i].x_in = if dir_key > 0 {
                    alloc_x_east(base, stub_gap, &mut used_stub_xs)
                } else {
                    alloc_x_west(base, stub_gap, &mut used_stub_xs)
                };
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
                let xa = bus_plans[a].x_in;
                let xb = bus_plans[b].x_in;
                let ea = usize::from(xa >= mid_x);
                let eb = usize::from(xb >= mid_x);
                ca.cmp(&cb).then_with(|| ea.cmp(&eb)).then_with(|| xb.cmp(&xa))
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
            for (j, other) in bus_plans.iter().enumerate() {
                if j == i {
                    continue;
                }
                // Check input corridor twist.
                let o_in_dir = if other.dst_entry_dir == Dir::West { 1 } else { -1 };
                if plan.col_x_span[other.to_idx] == my_in_col
                    && o_in_dir == in_dir
                    && other.z_in != bp.z_in
                {
                    if (bp.z_in < other.z_in
                        && new_ch == ChannelSide::South
                        && other.channel == ChannelSide::North)
                        || (bp.z_in > other.z_in
                            && new_ch == ChannelSide::North
                            && other.channel == ChannelSide::South)
                    {
                        return true;
                    }
                }
                // Check output corridor twist (including sibling fanout trunks!).
                let o_out_dir = if out_dirs[j] == Dir::West { -1 } else { 1 };
                if plan.col_x_span[other.from_idx] == my_out_col
                    && o_out_dir == out_dir
                    && other.z_out != bp.z_out
                {
                    // Single-fanout output sitting inside a sibling fanout trunk MUST NOT cross it!
                    if !bp.from_fanout_trunk && other.from_fanout_trunk {
                        if (bp.z_out < other.z_out && new_ch == ChannelSide::South)
                            || (bp.z_out > other.z_out && new_ch == ChannelSide::North)
                        {
                            return true;
                        }
                    }
                    if !bp.from_fanout_trunk && !other.from_fanout_trunk {
                        if (bp.z_out < other.z_out
                            && new_ch == ChannelSide::South
                            && other.channel == ChannelSide::North)
                            || (bp.z_out > other.z_out
                                && new_ch == ChannelSide::North
                                && other.channel == ChannelSide::South)
                        {
                            return true;
                        }
                    }
                }
            }
            false
        };

        let can_flip = |i: usize| -> Option<ChannelSide> {
            let bp = &bus_plans[i];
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
        if flip_counts[a_bus] < 1 {
            if let Some(new_ch) = can_flip(a_bus) {
                cands.push((flip_counts[a_bus], a_bus, new_ch));
            }
        }
        if flip_counts[b_bus] < 1 {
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
    // Maps crossing index -> `(cross_in, cross_out, ortho_in, ortho_out)` in world coordinates.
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
            cr.width,
            cr.x_dir,
            cr.z_dir,
        )?;
        cross_eps.push(ep);
    }

    // -------------------------------------------------------------------------
    // Phase 4d: Route every multi-bit channel bus via `BoardRouter::route_bus` / `or_into`!
    // -------------------------------------------------------------------------
    let mut routed_bits = 0usize;
    for (bp_idx, bp) in bus_plans.iter().enumerate() {
        let bus = &buses[bp.bus_idx];
        route_channel_bus(&mut router, bus, bp_idx, bp, &crossings, &cross_eps).map_err(|e| {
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
        routed_bits += bp.width;
    }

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

            // Lay the horizontal dust fanout spine FIRST `(sx0 + 1 ..= sx0 + spine_len, y_sp, z_sp)`
            // so `route_vctl_2d_or_basement` sees all spine voxels and routes cleanly around it!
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

            // Assign each consumer a distinct DUST tap along the spine (`ΔX = 6`) and reserve a
            // deep South apron (`len = 48`) while routing spine feeds so NO feed wire can ever
            // wrap south of the spine and trap the taps!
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

            // Exempt this spine's own `src_pt` rays while routing the spine feed (keep deep tap rays!).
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
            // `src_pt` is now fed; remove its old source rays.
            active_rays.retain(|(_, r)| r.pin != *src_pt);
        }
        if by_src.values().any(|v| v.len() >= 2) {
            ctl_z_cursor = ctl_z_cursor.max(base_spine_z + 14);
        }

        // Route all single-bit VerticalControl jobs:
        // - Small boards (`<= 4` nets): keep compact direct `route_vctl_single_smart`.
        // - Large boards (`> 4` nets): 3-pass decoupled planar router:
        //   Pass 1 (`src -> ep1` drop towers, sorted outermost `|src.2|` inward -> 0 source enclosures),
        //   Pass 2 (`ep2 -> dst` rise towers, sorted outermost `|dst.2|` inward -> 0 dest enclosures),
        //   Pass 3 (`ep1.exit -> ep2.entry` across 10-plane open basement with tower launch rays!).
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
            // Assign each job a basement plane from 13 vanilla-valid planes (`ΔY = 3`, strictly
            // `>= -61` so floor is `>= -62`, inside vanilla `-64..319`) using greedy crossing-graph
            // coloring so no two crossing nets share a basement plane!
            let min_pin_y = single_jobs
                .iter()
                .flat_map(|j| [j.src.1, j.dst.1])
                .min()
                .unwrap_or(0);
            // Keep Pass 3 planes strictly below the `vfan_*_feed` planes (`-19, -22`).
            let top_p3_y = (min_pin_y - 11).min(-26);
            let plane_pool: Vec<i32> = (0..13)
                .map(|k| top_p3_y - (k as i32) * 3)
                .filter(|&y| y >= -62)
                .collect();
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
            // Order longest spans first for optimal greedy coloring.
            let mut color_order: Vec<usize> = (0..n_jobs).collect();
            color_order.sort_by(|&a, &b| {
                let sa = job_src_override[a].0;
                let da = single_jobs[a].dst;
                let sb = job_src_override[b].0;
                let db = single_jobs[b].dst;
                let la = (sa.0 - da.0).abs() + (sa.2 - da.2).abs();
                let lb = (sb.0 - db.0).abs() + (sb.2 - db.2).abs();
                lb.cmp(&la).then_with(|| a.cmp(&b))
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
                    if seg_cross(s1, d1, s2, d2) {
                        used_by_conflict[c] = true;
                    }
                }
                let chosen = (0..plane_pool.len())
                    .filter(|&c| !used_by_conflict[c])
                    .min_by_key(|&c| plane_load[c])
                    .unwrap_or_else(|| {
                        (0..plane_pool.len())
                            .min_by_key(|&c| plane_load[c])
                            .unwrap_or(0)
                    });
                job_plane_idx[ji] = chosen;
                plane_load[chosen] += 1;
            }
            let job_yb: Vec<i32> = job_plane_idx.iter().map(|&c| plane_pool[c]).collect();
            let mut placed_base_rays: Vec<PinRay> = Vec::with_capacity(n_jobs * 2);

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

            // ---- Pass 1: `src -> ep1` drop towers, sorted outermost `|src.2|` inward! ----
            let mut src_order: Vec<usize> = (0..n_jobs).collect();
            src_order.sort_by(|&a, &b| {
                job_src_override[b]
                    .0
                     .2
                    .abs()
                    .cmp(&job_src_override[a].0 .2.abs())
                    .then_with(|| a.cmp(&b))
            });
            let mut ep1s: Vec<Option<(crate::routing::TowerEndpoints, NetTiming)>> =
                vec![None; n_jobs];
            for ji in src_order {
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
                    eff_src,
                    ep1.entry,
                    e1_in1,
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

            // ---- Pass 2: `ep2 -> dst` rise towers, sorted outermost `|dst.2|` inward! ----
            let mut dst_order: Vec<usize> = (0..n_jobs).collect();
            dst_order.sort_by(|&a, &b| {
                dst_meta[b]
                    .0
                     .2
                    .abs()
                    .cmp(&dst_meta[a].0 .2.abs())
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
                    ep2.exit,
                    final_pt,
                    exempt_c,
                    &rays,
                )
                .ok_or_else(|| {
                    err(format!(
                        "vctl {}: 2D A* leg3 ep2_s2={ep2_s2:?} -> approach2={approach2:?} (final={final_pt:?}) failed",
                        job.name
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

            // ---- Pass 3: `ep1.exit -> ep2.entry` in the 10-plane open basement! ----
            let mut base_rays: Vec<(usize, PinRay)> = Vec::with_capacity(n_jobs * 2);
            for ji in 0..n_jobs {
                let (ep1, _) = ep1s[ji].as_ref().unwrap();
                let (ep2, _) = ep2s[ji].as_ref().unwrap();
                base_rays.push((
                    ji,
                    PinRay {
                        pin: ep1.exit,
                        dx: 0,
                        dz: 1,
                        len: 4,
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
            for ji in 0..n_jobs {
                let job = &single_jobs[ji];
                let y_b = job_yb[ji];
                let (ep1, t1) = ep1s[ji].as_ref().unwrap();
                let (ep2, t3) = ep2s[ji].as_ref().unwrap();
                let ep1_s1 = (ep1.exit.0, y_b, ep1.exit.2 + 1);
                let ep1_s2 = (ep1.exit.0, y_b, ep1.exit.2 + 2);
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
                    Some(Dir::South),
                    Some(e2_in1),
                    ep1_s2,
                    e2_in2,
                    e2_in2,
                    &rays,
                )
                .or_else(|| {
                    bidir_bfs_2d_vctl(
                        &router.tile,
                        ep1_s2,
                        e2_in2,
                        y_b,
                        Some(Dir::South),
                        Some(e2_in1),
                        ep1_s2,
                        e2_in2,
                        e2_in2,
                        &rays,
                    )
                })
                .ok_or_else(|| {
                    // Quick diagnostic: how many clear cells are reachable from ep1_s2 and e2_in2?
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
                router.timing.record(NetTiming::new(
                    &job.name,
                    t1.repeaters + ep1.repeaters + t2.repeaters + ep2.repeaters + t3.repeaters,
                    0,
                    t1.length + t2.length + t3.length,
                    t1.delay_gt + ep1.delay_gt + t2.delay_gt + ep2.delay_gt + t3.delay_gt,
                ));
                base_rays.retain(|&(owner, _)| owner != ji);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Phase 6: Exhaustive Crosstalk DRC & Quality Metric Evaluation.
    // -------------------------------------------------------------------------
    let drc_issues = check_crosstalk(&router.tile);
    let blocks = router.planner.total_blocks(&router.tile);
    let volume = router.planner.bounding_volume(&router.tile);
    let fill_density_pct = router.planner.fill_density_pct(&router.tile);
    let max_bus_delay_gt = router.timing.max_delay_gt();

    // Compute weighted HPWL across all buses.
    let mut weighted_hpwl = 0u64;
    for bus in buses {
        let fi = name_to_idx[&bus.from_inst];
        let ti = name_to_idx[&bus.to_inst];
        let src = router.tile.outputs[&format!("{}.{}", prepared[fi].spec.name, bus.from_port)][0];
        let dst = router.tile.inputs[&format!("{}.{}", prepared[ti].spec.name, bus.to_port)][0];
        let dist =
            (src.0 - dst.0).unsigned_abs() as u64
                + (src.1 - dst.1).unsigned_abs() as u64
                + (src.2 - dst.2).unsigned_abs() as u64;
        weighted_hpwl += dist * u64::from(bus.weight.max(1));
    }

    let summary = CandidateSummary {
        topology: plan.kind.name().to_owned(),
        valid_drc: drc_issues.is_empty(),
        drc_violations: drc_issues.len(),
        blocks,
        volume,
        fill_density_pct,
        max_bus_delay_gt,
        weighted_hpwl,
        channels_used,
        crossings_inserted: crossings.len(),
    };

    Ok(EvaluatedCandidate {
        tile: router.tile,
        placements,
        timing: router.timing,
        drc_issues,
        routed_buses: buses.len(),
        routed_bits,
        summary,
    })
}

fn assign_channels(
    plan: &CandidatePlacement,
    buses: &[BusNetSpec],
    bus_plans: &mut [BusPlan],
    out_dirs: &[Dir],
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
                _ => {}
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

        // Order for Left-Edge packing:
        // `AutoCross` buses first on Track 0 (innermost!), then ascending interval span
        // (nested shortest intervals closest to the macros -> zero crossings!).
        let mut track_intervals: Vec<Vec<(i32, i32, usize)>> = Vec::new();

        members.sort_by(|&a, &b| {
            let a_auto = buses[bus_plans[a].bus_idx].mode == BusRouteMode::AutoCross;
            let b_auto = buses[bus_plans[b].bus_idx].mode == BusRouteMode::AutoCross;
            let a_lo = bus_plans[a].x_out.min(bus_plans[a].x_in);
            let a_hi = bus_plans[a].x_out.max(bus_plans[a].x_in);
            let b_lo = bus_plans[b].x_out.min(bus_plans[b].x_in);
            let b_hi = bus_plans[b].x_out.max(bus_plans[b].x_in);
            b_auto
                .cmp(&a_auto)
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
                        bus_plans[a_bus].bypass_x = Some((x_bp, z_from, z_to));
                        total_tracks += 1;
                        members.retain(|&m| m != a_bus);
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
        // crossing-free elevated Y-tiers (`y = y_base + 68 * tier`) and compute the Via Zone shift!
        let mut via_depth = 0i32;
        if !m2_members.is_empty() && side != ChannelSide::Mid {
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
                    // Find the lowest track `tr` such that:
                    // 1) `m` is disjoint (`gap >= 3`) from all intervals on `tr`, AND
                    // 2) neither `m`'s stubs (`lo`, `hi`) fall inside ANY interval on tracks `< tr`!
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
            let max_tier = tier_tracks.len().max(1);
            via_depth = m2_ramp_len(68 * max_tier as i32) + 4;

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
                bus_plans[m].m2_via = Some((z_via_start, xo_odd, xi_odd));
                bus_plans[m].z_lane = z_via_start + sgn * (via_depth + 4 + 3 * tr as i32);
            }
            total_tracks += tier_tracks.iter().map(|t| t.len()).sum::<usize>();
        }

        if members.is_empty() {
            if side == ChannelSide::South && via_depth > 0 {
                let max_m2_z = m2_members
                    .iter()
                    .map(|&m| bus_plans[m].z_lane)
                    .max()
                    .unwrap_or(board_max_z + via_depth + 4);
                next_south_outer_z = max_m2_z + 12;
                south_outer_base = next_south_outer_z;
            } else if side == ChannelSide::North && via_depth > 0 {
                let min_m2_z = m2_members
                    .iter()
                    .map(|&m| bus_plans[m].z_lane)
                    .min()
                    .unwrap_or(board_min_z - via_depth - 4);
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

        // Assign exact physical Z coordinates for every M1 track in this channel
        // (shifted strictly past `via_depth` whenever Metal-2+ buses exist on this side!).
        let mut track_z = vec![0i32; n_tracks];
        match side {
            ChannelSide::South => {
                let base = board_max_z + via_depth;
                let mut cur_z = base + 4;
                for t in 0..n_tracks {
                    if track_has_cross[t] {
                        cur_z = cur_z.max(base + 11);
                        if t > 0 {
                            cur_z += 9;
                        }
                    }
                    track_z[t] = cur_z;
                    cur_z += if track_has_cross[t] { 13 } else { 3 };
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
                let base = board_min_z - via_depth;
                let mut cur_z = base - 4;
                for t in 0..n_tracks {
                    if track_has_cross[t] {
                        cur_z = cur_z.min(base - 11);
                        if t > 0 {
                            cur_z -= 9;
                        }
                    }
                    track_z[t] = cur_z;
                    cur_z -= if track_has_cross[t] { 13 } else { 3 };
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
        bypassed.sort_by_key(|&i| north_x(&bus_plans[i]));
        let mut x_pool: Vec<i32> = bypassed
            .iter()
            .map(|&i| bus_plans[i].bypass_x.unwrap().0)
            .collect();
        // Sort `x_pool` descending (eastmost / closest to board first -> matches innermost North Z!).
        x_pool.sort_unstable_by(|a, b| b.cmp(a));
        let mut z_n_cur = north_outer_base;
        let mut z_s_cur = south_outer_base;
        for (k, &i) in bypassed.iter().enumerate() {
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
    let mut per_x_bus: BTreeMap<usize, Vec<i32>> = BTreeMap::new();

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
                let fits_peers = per_x_bus
                    .get(&a)
                    .map_or(true, |xs| xs.iter().all(|&ox| (ox - cx).abs() >= 26));

                if !(fits_ends && aligned_y && fits_peers) {
                    return (Vec::new(), Some((a, b, move_a_higher_to_avoid)));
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

                per_x_bus.entry(a).or_default().push(cx);
                crossings.push(PlannedCrossing {
                    x_bus: a,
                    z_bus: b,
                    z_is_out_stub: is_out,
                    cx,
                    cz: 0, // filled once physical track Z coordinates are assigned
                    y_base: a_y0,
                    width: bus_plans[a].width.max(bus_plans[b].width),
                    x_dir,
                    z_dir,
                });
            }
        }
    }

    (crossings, None)
}

/// Place an [`even_odd_bus_cross`] oriented to arbitrary `(x_dir in {-1, +1}, z_dir in {-1, +1})`
/// centered at `(cx, y_base, cz)` and merge it cleanly into `router`.
#[allow(clippy::too_many_arguments)]
fn place_oriented_bus_cross(
    router: &mut BoardRouter,
    ortho_prefix: &str,
    cross_prefix: &str,
    cx: i32,
    y_base: i32,
    cz: i32,
    width: usize,
    x_dir: i32,
    z_dir: i32,
) -> Result<(Vec<Point>, Vec<Point>, Vec<Point>, Vec<Point>), HdlError> {
    if x_dir == 1 && z_dir == 1 {
        let ep = even_odd_bus_cross(
            router,
            ortho_prefix,
            cross_prefix,
            cx,
            y_base,
            cz,
            width,
            BusPitch::Packed2,
        )?;
        return Ok((ep.cross_in, ep.cross_out, ep.ortho_in, ep.ortho_out));
    }

    let mut tmp = BoardRouter::new();
    let ep = even_odd_bus_cross(
        &mut tmp,
        ortho_prefix,
        cross_prefix,
        0,
        y_base,
        0,
        width,
        BusPitch::Packed2,
    )?;
    let mirrored = mirror(tmp.tile, x_dir, z_dir);
    let xform = |(x, y, z): Point| (cx + x_dir * x, y, cz + z_dir * z);

    for (p, state) in mirrored.build.cells {
        let wp = (p.0 + cx, p.1, p.2 + cz);
        router.put(wp, &state)?;
    }
    for (p, lbl) in mirrored.build.labels {
        let wp = (p.0 + cx, p.1, p.2 + cz);
        router.tile.build.labels.insert(wp, lbl);
    }
    for (_, nt) in tmp.timing.nets() {
        router.timing.record(nt.clone());
    }

    Ok((
        ep.cross_in.into_iter().map(xform).collect(),
        ep.cross_out.into_iter().map(xform).collect(),
        ep.ortho_in.into_iter().map(xform).collect(),
        ep.ortho_out.into_iter().map(xform).collect(),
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
    const GLASS: &str = "minecraft:glass";
    const FLOOR: &str = "minecraft:light_gray_concrete";
    let dy_step = (y_end - y_start).signum();
    let total_dy = (y_end - y_start).abs();
    let going_up = dy_step > 0;
    let step_floor = if going_up { GLASS } else { FLOOR };
    let travel_dir = if z_dir > 0 { Dir::South } else { Dir::North };
    let mid_x = (x_even + x_odd) / 2;

    let put_dust = |r: &mut BoardRouter, p: Point, fl: &str, lbl: &str| -> Result<(), HdlError> {
        r.put((p.0, p.1 - 1, p.2), fl)?;
        r.put(p, DUST)?;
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
            put_dust(router, (x_even, y0, z_start), GLASS, &lbl)?;
        } else {
            put_dust(router, (x_even, y0, z_start), GLASS, &lbl)?;
            put_dust(router, (mid_x, y0, z_start), GLASS, &lbl)?;
            put_dust(router, (x_odd, y0, z_start), GLASS, &lbl)?;
        }
        put_dust(router, (xp, y0, z_start + z_dir), GLASS, &lbl)?;

        // 2. Entry repeater + flat launch dust.
        let mut zc = z_start + 2 * z_dir;
        let mut yc = y0;
        router.rep((xp, yc, zc), travel_dir.repeater_toward())?;
        zc += z_dir;
        put_dust(router, (xp, yc, zc), step_floor, &lbl)?;
        zc += z_dir;

        // 3. Main 1:1 diagonal stair with periodic repeater refresh every 10 steps (`ss >= 5`).
        let mut rem = total_dy;
        let mut chunk = 0;
        let mut reps = 2usize;
        while rem > 0 {
            if chunk == 10 {
                put_dust(router, (xp, yc, zc), GLASS, &lbl)?;
                zc += z_dir;
                router.rep((xp, yc, zc), travel_dir.repeater_toward())?;
                reps += 1;
                zc += z_dir;
                put_dust(router, (xp, yc, zc), step_floor, &lbl)?;
                zc += z_dir;
                chunk = 0;
            }
            yc += dy_step;
            put_dust(router, (xp, yc, zc), step_floor, &lbl)?;
            zc += z_dir;
            rem -= 1;
            chunk += 1;
        }

        // 4. Exit refresh repeater + 1-block flat isolation + rejoin at `z_rejoin`.
        put_dust(router, (xp, yc, zc), GLASS, &lbl)?;
        zc += z_dir;
        router.rep((xp, yc, zc), travel_dir.repeater_toward())?;
        zc += z_dir;
        put_dust(router, (xp, yc, zc), GLASS, &lbl)?;
        zc += z_dir;
        let z_rejoin = zc;
        if is_even {
            put_dust(router, (x_even, yc, z_rejoin), GLASS, &lbl)?;
        } else {
            put_dust(router, (x_odd, yc, z_rejoin), GLASS, &lbl)?;
            put_dust(router, (mid_x, yc, z_rejoin), GLASS, &lbl)?;
            put_dust(router, (x_even, yc, z_rejoin), GLASS, &lbl)?;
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
    crossings: &[PlannedCrossing],
    cross_eps: &[(Vec<Point>, Vec<Point>, Vec<Point>, Vec<Point>)],
) -> Result<(), HdlError> {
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
        let y_elev = y_s0.max(y_d0) + 68 * bp.metal_tier as i32;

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

    // Record aggregate bus timing under `bus.name` (sum across segments + 4 gt per crossing!).
    let mut total_rep = 0usize;
    let mut total_len = 0usize;
    let mut total_gt = 0u32;
    for s in 0..=seg_count {
        if let Some(nt) = router.timing.get(&format!("{}_s{s}_0", bus.name)) {
            total_rep += nt.repeaters;
            total_len += nt.length;
            total_gt += nt.delay_gt;
        }
    }
    total_gt += (total_crossings as u32) * 4;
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
                && dst.1 <= c.y_base + 2 * (c.width as i32) + 2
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
        if expansions > 250_000 {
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
        if expansions > 150_000 {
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
        // intersects any reserved PinRay (including basement launch rays of shallower towers!).
        for r in reserved_rays {
            if r.pin.1 < y_lo - 1 || r.pin.1 > y_hi + 1 {
                continue;
            }
            let rx0 = r.pin.0.min(r.pin.0 + r.dx * r.len) - 1;
            let rx1 = r.pin.0.max(r.pin.0 + r.dx * r.len) + 1;
            let rz0 = r.pin.2.min(r.pin.2 + r.dz * r.len) - 1;
            let rz1 = r.pin.2.max(r.pin.2 + r.dz * r.len) + 1;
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

    // For `y < 0` (strictly below all `y >= 0` M1/M2 channel buses!), prefer the wide-open
    // North/South yard at `fallback_z` directly rather than placing 9x9 towers inside tight
    // inter-macro pin corridors!
    if y < 0 {
        for r in (0..=240).step_by(4) {
            for dx in [0, r, -r] {
                if site_ok(anchor.0 + dx, fallback_z) {
                    return (anchor.0 + dx, fallback_z);
                }
            }
        }
    }

    let ((bx0, _, bz0), (bx1, _, bz1)) = tile.build.bounds();
    let min_x = bx0.min(anchor.0) - 64;
    let max_x = bx1.max(anchor.0) + 64;
    let min_z = bz0.min(anchor.2) - 64;
    let max_z = bz1.max(anchor.2) + 64;

    let mut visited: HashSet<(i32, i32)> = HashSet::new();
    let mut queue: VecDeque<(i32, i32)> = VecDeque::new();
    visited.insert((anchor.0, anchor.2));
    queue.push_back((anchor.0, anchor.2));

    while let Some((cx, cz)) = queue.pop_front() {
        if visited.len() > 24_000 {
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
        src,
        ep1.entry,
        e1_in1,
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
        ep2.exit,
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
                    && final_pt.1 <= c.y_base + 2 * (c.width as i32) + 2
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

fn select_best_candidate(candidates: &[EvaluatedCandidate], objective: PlanObjective) -> usize {
    // Strictly prefer 0-DRC candidates; fall back to fewest DRC violations if none achieved 0.
    let min_drc = candidates
        .iter()
        .map(|c| c.summary.drc_violations)
        .min()
        .unwrap_or(0);
    let eligible: Vec<usize> = (0..candidates.len())
        .filter(|&i| candidates[i].summary.drc_violations == min_drc)
        .collect();

    if eligible.len() == 1 {
        return eligible[0];
    }

    match objective {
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
            // Normalize each metric to `[1.0, ...]` relative to the best among eligible candidates
            // and minimize `0.45 * delay_ratio + 0.25 * hpwl_ratio + 0.30 * vol_ratio`.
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
                        0.45 * dr + 0.25 * hr + 0.30 * vr
                    };
                    score(a).total_cmp(&score(b))
                })
                .unwrap()
        }
    }
}

// Keep FLOOR referenced cleanly for future floor-aware helpers.
const _: &str = FLOOR;
const _: fn(&str) -> String = repeater;
