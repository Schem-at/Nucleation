//! Place the reachable BLIF graph behind fixed pins, then route it in 3D.
mod factor;
mod lanes;
pub use lanes::{BusRun, CellSite, LaneLayout};
mod orient;
mod plan;
pub use plan::{Candidate, Objective, PlanOptions, PlanReport, TimingArc};
mod place;
pub(crate) use place::selector_ports;
mod placement;
mod register;
mod route;
pub(crate) use route::{Net, Space};

use crate::{blif, logic::Compiler, Build, Compiled, HdlError, Stats};
use std::collections::{BTreeMap, BTreeSet};

/// Primary BLIF pins mapped to (column, row) as seen facing east.
/// Coordinates are ordinal. Larger columns are to the right, larger rows
/// are higher. Only primary pins are constrained.
pub type PortLayout = BTreeMap<String, (i32, i32)>;
type Point = (i32, i32, i32);
fn offset(p: Point, q: Point) -> Point {
    (p.0 + q.0, p.1 + q.1, p.2 + q.2)
}

/// Horizontal edges always span three blocks to leave space for a repeater.
/// Repeated words can share a tighter vertical routing lattice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Grid {
    #[default]
    Standard,
    Stacked,
    Compact,
}
impl Grid {
    fn rise(self) -> i32 {
        match self {
            Self::Standard => 3,
            Self::Stacked | Self::Compact => 2,
        }
    }

    fn row_steps(self) -> i32 {
        match self {
            Self::Compact => 2,
            Self::Stacked | Self::Standard => 3,
        }
    }

    fn at(self, p: Point) -> Point {
        (3 * p.0, self.rise() * p.1, 3 * p.2)
    }

    fn lattice(self, (x, y, z): Point) -> Point {
        (x / 3, y / self.rise(), z / 3)
    }
}
fn put(b: &mut Build, p: Point, s: &str) -> Result<(), HdlError> {
    if let Some(prev) = b.cells.insert(p, s.to_owned()) {
        return Err(HdlError::Layout(format!(
            "collision at {p:?} between {prev} and {s}"
        )));
    }
    Ok(())
}

fn pins(parsed: &blif::Blif, layout: &PortLayout, fixed: bool) -> Result<Vec<Point>, HdlError> {
    let mut ports = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut cols = BTreeSet::new();
    let mut rows = BTreeSet::new();
    let mut positions = Vec::new();
    for n in parsed.inputs.iter().chain(&parsed.outputs) {
        let &(x, y) = layout
            .get(n)
            .ok_or_else(|| HdlError::Layout(format!("missing pin {n}")))?;
        if !ports.insert(n) || !used.insert((x, y)) {
            return Err(HdlError::Layout(format!(
                "duplicate pin or occupied position for {n} at ({x},{y})"
            )));
        }
        cols.insert(x);
        rows.insert(y);
        positions.push((x, y));
    }
    if let Some(n) = layout.keys().find(|k| !ports.contains(k)) {
        return Err(HdlError::Layout(format!("unknown pin {n}")));
    }
    if fixed {
        // Physical tile connections reserve tracks even where another
        // row or column carries no pins. Leave zero at the tile origin.
        return Ok(positions.into_iter().map(|(x, y)| (1, y, 2 * x)).collect());
    }
    let rank = |values: BTreeSet<i32>| {
        values
            .into_iter()
            .enumerate()
            .map(|(i, v)| (v, i as i32))
            .collect::<BTreeMap<_, _>>()
    };
    let (cols, rows) = (rank(cols), rank(rows));
    Ok(positions
        .into_iter()
        .map(|(x, y)| (1, rows[&y], 2 * cols[&x]))
        .collect())
}

/// Compile a combinational or single-clock rising-edge BLIF with a constrained I/O panel. An empty map
/// uses [`crate::compile_blif`]. Otherwise give every primary pin a unique
/// (column, row). Logic clusters are free to move in all three axes.
/// Signal dependencies come from the BLIF, including long-range fanout.
/// Use Yosys `synth -lut 3` for small lookup tables.
///
/// ```
/// use nucleation_hdl::{compile_blif_with_layout, PortLayout};
/// let layout = PortLayout::from([
///     ("x".into(), (0, 0)), ("s".into(), (1, 0)),
///     ("y".into(), (0, 1)), ("t".into(), (1, 1)),
/// ]);
/// let text=".inputs x y\n.outputs s t\n.names x s\n1 1\n.names x y t\n01 1\n10 1\n";
/// let design = compile_blif_with_layout(text, "panel", &layout)?;
/// assert!(design.levers[0].1.1 < design.levers[1].1.1);
/// # Ok::<(), nucleation_hdl::HdlError>(())
/// ```
pub fn compile_blif_with_layout(
    text: &str,
    name: &str,
    layout: &PortLayout,
) -> Result<Compiled, HdlError> {
    if layout.is_empty() {
        return crate::compile_blif(text, name);
    }
    plan_blif(text, name, layout, &PlanOptions::default()).map(|(c, _)| c)
}

/// Route a nonempty pin layout with explicit objectives. Evaluates a fixed
/// portfolio of shapes and returns the selected design and its timing report.
/// A private mux selecting feedback or new data can join its latch as an
/// enabled register. See [`PlanReport::enabled_registers`] for the selected
/// physical implementation. For large sequential designs, the planner
/// first clusters cells on deep data paths and tries a six-block row pitch.
/// A failed search means the portfolio did not meet the constraints.
pub fn plan_blif(
    text: &str,
    name: &str,
    layout: &PortLayout,
    options: &PlanOptions,
) -> Result<(Compiled, PlanReport), HdlError> {
    compile_panel(text, name, layout, options, None, false, false)
}

/// Plan two regions of repeated logic with a protected channel between them.
/// The pin panel determines bit order, pitch and alignment. Each bus has a
/// fixed direction inferred from its driver. The channel uses the same
/// bit axis for every word, including return traffic. A row of anchors
/// keeps horizontal words flat unless the opposite end supplies a vertical
/// word instead. A column of anchors sets the vertical stack directly.
/// Use [`LaneLayout::infer`] for indexed words or specify both regions
/// for arbitrary net names.
/// Adjacent ascending stages of `G | (P & C)` can share a carry-cancel
/// tower on the four-block grid. See [`PlanReport::carry_stacks`] for
/// the selected tap groups. Timing arcs list the physical inputs to each
/// tap, including inputs shared with lower taps. Scored objectives compare
/// local write enables with separate feedback selectors. [`Objective::FirstFit`]
/// tries the separate selectors first to retain established lane timing.
pub fn plan_lanes(
    text: &str,
    name: &str,
    layout: &PortLayout,
    lanes: &LaneLayout,
    options: &PlanOptions,
) -> Result<(Compiled, PlanReport), HdlError> {
    compile_panel(text, name, layout, options, Some(lanes), false, false)
}

/// Plan a lane layout with a second panel on the opposite side.
/// All primary inputs except the clock move to the rear. The clock and
/// outputs stay at the front. Both panels use a common column/row system
/// viewed facing east, so a player facing west sees the input columns in
/// reverse order. The planner selects the depth of the rear panel from
/// the placed cells. A design without data inputs uses only the front.
pub fn plan_lanes_rear(
    text: &str,
    name: &str,
    layout: &PortLayout,
    lanes: &LaneLayout,
    options: &PlanOptions,
) -> Result<(Compiled, PlanReport), HdlError> {
    compile_panel(text, name, layout, options, Some(lanes), true, false)
}

// The attaching tile defines a six-block grid on the front face.
pub(crate) fn plan_socket(
    text: &str,
    layout: &PortLayout,
    lanes: Option<&LaneLayout>,
) -> Result<(Compiled, PlanReport), HdlError> {
    if layout
        .values()
        .any(|&(x, y)| x.unsigned_abs() > 1024 || y.unsigned_abs() > 1024)
    {
        return Err(HdlError::Layout("socket pin outside routing grid".into()));
    }
    compile_panel(
        text,
        "logic",
        layout,
        &PlanOptions::default(),
        lanes,
        false,
        true,
    )
}

fn compile_panel(
    text: &str,
    name: &str,
    layout: &PortLayout,
    options: &PlanOptions,
    lanes: Option<&LaneLayout>,
    rear: bool,
    fixed: bool,
) -> Result<(Compiled, PlanReport), HdlError> {
    let parsed = blif::parse_blif(text)?;
    let clock_net = crate::seq_checks(&parsed)?;
    if parsed.inputs.is_empty() || parsed.outputs.is_empty() {
        return Err(HdlError::Layout(
            "a pin panel needs inputs and outputs".into(),
        ));
    }
    if parsed.nodes.iter().any(|(n, _)| parsed.inputs.contains(n)) {
        return Err(HdlError::Parse(
            "a primary input is also driven by logic".into(),
        ));
    }
    let mut pins = pins(&parsed, layout, fixed)?;
    let mut inputs = parsed.inputs.clone();
    if let Some(clk) = &clock_net {
        let i = inputs.iter().position(|p| p == clk).unwrap();
        let pos = pins.remove(i);
        pins.push(pos);
        inputs.remove(i);
    }
    let q: Vec<_> = parsed.latches.iter().map(|l| l.output.clone()).collect();
    if q.iter().any(|n| parsed.inputs.contains(n)) {
        return Err(HdlError::Parse(
            "duplicate latch and primary input driver".into(),
        ));
    }
    let data: Vec<_> = inputs.iter().chain(&q).cloned().collect();
    let (nodes, consts) = blif::fold(&parsed)?;
    let const_nets = consts.len();
    let mut comp = Compiler::new(&data, &parsed.outputs, nodes.clone(), consts.clone());
    comp.mark_external(&q);
    let mut outputs = Vec::new();
    for pin in &parsed.outputs {
        outputs.push((pin.clone(), comp.value(pin, 1)?));
    }
    let mut next = Vec::new();
    for l in &parsed.latches {
        next.push(comp.value(&l.input, 1)?);
    }
    comp.levelise();
    // For large sequential networks, start with a packed, timing-driven
    // placement. Repeated blind retries of tight, unreserved cells are
    // expensive here, and a nine-block panel pitch can exceed world height.
    let grids: &[Grid] = if fixed {
        &[Grid::Stacked]
    } else if lanes.is_some() {
        &[Grid::Compact, Grid::Stacked, Grid::Standard]
    } else if clock_net.is_some() && nodes.len() + parsed.latches.len() >= 512 {
        &[Grid::Stacked, Grid::Standard]
    } else {
        &[Grid::Standard]
    };
    let mut search = place::Search::default();
    // Feedback changes the shape of the register band, so the most
    // compact cell need not produce the shortest clock or smallest chip.
    // Keep the established lane geometry first on standalone panels.
    // Free layouts and fixed sockets try local feedback before separate
    // muxes. Skip duplicate searches if no register matches.
    let separate = Default::default();
    let folded = place::enables(&nodes, &parsed.latches, &comp.pos, lanes);
    let variants: &[_] = if folded.is_empty() {
        &[&separate]
    } else if lanes.is_some() && !fixed {
        &[&separate, &folded]
    } else {
        &[&folded, &separate]
    };
    'variants: for &enabled in variants {
        for &grid in grids {
            let pins: Vec<_> = pins
                .iter()
                .map(|&(x, y, z)| (x, y * grid.row_steps(), z))
                .collect();
            let mut graph = place::netlist(
                &comp,
                &nodes,
                &consts,
                &pins,
                &parsed.latches,
                place::Mapping {
                    grid,
                    lanes,
                    enabled,
                },
            )?;
            graph.fixed = fixed;
            let lane_map = match lanes
                .map(|spec| lanes::Map::new(spec, &graph, &pins, &inputs, &parsed))
                .transpose()
            {
                Ok(m) => m,
                Err(e) => {
                    search.last_error = Some(e);
                    continue;
                }
            };
            if let Some(map) = &lane_map {
                graph.carries.connect(map, &mut graph.cells)?;
                graph.rear = rear && !inputs.is_empty();
            }
            graph.build(&comp, &pins, options, lane_map.as_ref(), &mut search);
            if search.best.is_some() && options.objective == Objective::FirstFit {
                break 'variants;
            }
        }
    }
    let mut report = search.report;
    let (graph, placed) = match search.best {
        Some(result) => result,
        None if !report.candidates.is_empty() => {
            return Err(HdlError::Layout(format!(
                "{} routed layouts exceeded the requested volume or delay budget",
                report.candidates.len()
            )))
        }
        None => return Err(search.last_error.unwrap()),
    };
    report.carry_stacks = graph.carries.runs(&graph.cells);
    let latches = parsed
        .latches
        .iter()
        .zip(next)
        .enumerate()
        .map(|(k, (l, d_val))| crate::LatchSpec {
            q: l.output.clone(),
            d: l.input.clone(),
            d_val,
            init: l.init_bit(),
            q_rail: comp.rail_of(&l.output),
            d_port: placed.probes[&format!("dff{k}.d")],
            q_port: placed.probes[&format!("dff{k}.q")],
        })
        .collect();
    let clock = clock_net.map(|net| crate::Clock {
        net,
        lever: placed.clock.unwrap(),
        est_min_period_gt: crate::seq::DFF_MIN_PERIOD_GT
            + report.candidates[report.selected].delay_gt
            + placed.clock_delay_gt,
    });
    let stats = Stats {
        prims: graph.prims,
        levels: graph.depth,
        peephole_removed: graph.aliases,
        const_nets,
        blocks: placed.build.cells.len(),
        bounds: placed.build.bounds(),
    };
    Ok((
        Compiled {
            name: name.to_owned(),
            build: placed.build,
            probes: placed.probes,
            levers: placed.levers,
            inputs,
            outputs,
            latches,
            clock,
            comp,
            stats,
        },
        report,
    ))
}
