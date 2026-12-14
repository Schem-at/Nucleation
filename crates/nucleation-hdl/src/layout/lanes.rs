//! Word-level constraints for repeated gates and separated signal bundles.
use super::{place::Graph, placement, route::Space, HdlError, Point};
use std::collections::{BTreeMap, BTreeSet};

/// Connectivity constraints for two blocks joined by parallel words.
/// Only logical names go here. The planner chooses physical coordinates.
/// Each word lists BLIF drivers in the same bit order as `anchors`.
#[derive(Debug, Clone)]
pub struct LaneLayout {
    /// Distinct vertical panel pins, in ascending or descending row order.
    pub anchors: Vec<String>,
    /// Repeated words per region. Leave both lists empty to infer membership.
    /// Each listed live net must belong to exactly one word.
    /// Use an empty name for a missing bit. Unlisted gates form a separate
    /// cluster. Each expansion of a LUT stays with its bit.
    pub regions: [Vec<Vec<String>>; 2],
    /// Each bus has a single driving region. All its bits must be live and
    /// have at least one load in the opposite region. The planner orders
    /// tracks by fanout, then packs up to three side by side with one block
    /// of air between tracks. Read physical coordinates from [`BusRun`].
    pub buses: Vec<Vec<String>>,
}

/// Physical extent of one gate, including support blocks and port contacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellSite {
    /// Unique compiler signal ID.
    pub signal: String,
    /// Inclusive lower corner.
    pub min: Point,
    /// Inclusive upper corner of the reserved gate box.
    pub max: Point,
    /// Region, word index within region, bit index. None for unconstrained logic.
    pub group: Option<(usize, usize, usize)>,
}

/// An electrically mandatory section of a routed signal, in block coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusRun {
    /// Signal ID used by timing and route labels.
    pub signal: String,
    /// Index into the declared buses.
    pub bus: usize,
    /// Position in the word.
    pub bit: usize,
    /// Upstream end.
    pub start: Point,
    /// Downstream end.
    pub finish: Point,
}

// One approach step at each end, then a protected straight span.
const HALF: i32 = 2;

/// Geometry of one placement attempt, measured in routing lattice steps.
#[derive(Clone, Copy)]
pub(super) struct Trial {
    pub spacing: Point,
    pub clearance: i32,
    extra_columns: i32,
    toward_panel: i32,
    control_gap: i32,
    pair_columns: bool,
}

impl Trial {
    pub(super) fn minimum_spacing(self) -> Point {
        let (x, y, z) = self.spacing;
        (x - i32::from(self.pair_columns), y, z)
    }
    pub fn socket(geometry: (Point, i32)) -> Self {
        Self {
            control_gap: 2,
            ..Self::regular(geometry)
        }
    }
    pub fn regular((spacing, clearance): (Point, i32)) -> Self {
        // Trade one track on the panel side for one on the control side.
        Self {
            spacing,
            clearance,
            pair_columns: false,
            extra_columns: 0,
            toward_panel: 0,
            control_gap: clearance.max(4 - clearance),
        }
    }
}
pub(super) const PORTFOLIO: [(Point, i32); 11] = [
    ((0, 0, 0), 2),
    ((0, 0, 0), 1),
    ((0, 0, 1), 2),
    ((0, 0, 0), 3),
    ((1, 0, 0), 2),
    ((1, 0, 1), 2),
    ((2, 0, 1), 3),
    ((2, 2, 2), 3),
    ((3, 2, 2), 3),
    ((3, 2, 3), 3),
    ((4, 2, 3), 4),
];
pub(super) struct Map {
    pub groups: Vec<Option<(usize, usize, usize)>>,
    rows: Vec<i32>,
    anchor_z: i32,
    buses: Vec<Vec<usize>>,
    slots: [Vec<Vec<usize>>; 2],
    local_feedback: bool,
}
impl Map {
    pub fn new(
        spec: &LaneLayout,
        g: &Graph,
        pins: &[Point],
        inputs: &[String],
        parsed: &crate::blif::Blif,
    ) -> Result<Self, HdlError> {
        let outputs = &parsed.outputs;
        let width = spec.anchors.len();
        if width < 2 || spec.buses.is_empty() {
            return Err(HdlError::Layout(
                "at least two anchor pins and one bus are required".into(),
            ));
        }
        let mut anchors = Vec::new();
        for name in &spec.anchors {
            let i = inputs
                .iter()
                .chain(outputs)
                .position(|p| p == name)
                .ok_or_else(|| HdlError::Layout(format!("unknown data anchor {name}")))?;
            anchors.push(pins[i]);
        }
        let dz = anchors[0].2;
        let step = anchors[1].1 - anchors[0].1;
        if step == 0
            || anchors.iter().any(|p| p.2 != dz)
            || anchors.windows(2).any(|w| w[1].1 - w[0].1 != step)
        {
            return Err(HdlError::Layout(
                "anchors must form one regularly spaced vertical column".into(),
            ));
        }
        let inferred;
        let regions = if spec.regions.iter().all(Vec::is_empty) {
            inferred = spec.partition(g, pins.len(), parsed)?;
            &inferred
        } else {
            &spec.regions
        };
        let mut groups = vec![None; g.cells.len()];
        let mut slots = [Vec::new(), Vec::new()];
        for (side, words) in regions.iter().enumerate() {
            for (w, word) in words.iter().enumerate() {
                if word.len() != width {
                    return Err(HdlError::Layout(format!(
                        "region {side} word {w} has wrong width"
                    )));
                }
                let mut expanded = BTreeMap::<usize, Vec<usize>>::new();
                for (bit, name) in word.iter().enumerate() {
                    if name.is_empty() {
                        continue;
                    }
                    let range = g
                        .ranges
                        .get(name)
                        .ok_or_else(|| HdlError::Layout(format!("missing live driver {name}")))?;
                    for (j, k) in range.clone().rev().enumerate() {
                        if groups[k].replace((side, w, bit)).is_some() {
                            return Err(HdlError::Layout(format!("repeated lane driver {name}")));
                        }
                        if g.cells[k].span.1 >= step.abs() {
                            return Err(HdlError::Layout(format!(
                                "cell {name} exceeds the anchor pitch"
                            )));
                        }
                        expanded.entry(j).or_default().push(k);
                    }
                }
                slots[side].extend(expanded.into_values());
            }
        }
        let mut used = BTreeSet::new();
        let mut buses = Vec::new();
        for (i, word) in spec.buses.iter().enumerate() {
            if word.len() != width {
                return Err(HdlError::Layout(format!("bus {i} has wrong width")));
            }
            let mut drivers = Vec::new();
            let mut source = None;
            for (bit, name) in word.iter().enumerate() {
                let k = g
                    .ranges
                    .get(name)
                    .and_then(|r| r.clone().next_back())
                    .ok_or_else(|| HdlError::Layout(format!("missing bus driver {name}")))?;
                let Some((side, _, b)) = groups[k] else {
                    return Err(HdlError::Layout(format!("bus driver {name} has no region")));
                };
                if bit != b || source.replace(side).is_some_and(|s| s != side) || !used.insert(k) {
                    return Err(HdlError::Layout(format!(
                        "invalid lane or driver for bus {i} bit {bit}"
                    )));
                }
                if !g.edges.iter().any(|&(a, b)| {
                    a == pins.len() + k
                        && b >= pins.len()
                        && groups[b - pins.len()].is_some_and(|(s, _, _)| s != side)
                }) {
                    return Err(HdlError::Layout(format!(
                        "bus {name} lacks a receiver in the other region"
                    )));
                }
                drivers.push(k);
            }
            buses.push(drivers);
        }
        let local_feedback =
            g.grid == super::Grid::Compact && g.enabled.keys().any(|&k| groups[k].is_some());
        Ok(Self {
            local_feedback,
            groups,
            rows: anchors.iter().map(|p| p.1).collect(),
            anchor_z: dz,
            buses,
            slots,
        })
    }
    /// With only one free track between word rows, give ramps room
    /// along X, then split the clearance across X and Z. Try a wider
    /// gate array before increasing height. Off-center bundles expose
    /// different routes into the two regions without changing bus order.
    pub fn compact(&self, stacks: bool, rear: bool) -> Vec<Trial> {
        let bundle = self.buses.len() as i32;
        let square = Trial {
            spacing: (1, 0, 1),
            clearance: 2,
            pair_columns: false,
            extra_columns: 0,
            toward_panel: bundle,
            control_gap: 0,
        };
        let wide = Trial {
            extra_columns: 1,
            ..square
        };
        let mut trials = Vec::new();
        if stacks {
            // The towers occupy the intermediate plane. First leave
            // two extra tracks between gate columns, then add one for
            // turns along Z and try both central and offset bundles.
            let open = Trial {
                spacing: (2, 0, 1),
                clearance: 1,
                control_gap: 0,
                ..square
            };
            let tight = Trial {
                spacing: (2, 0, 0),
                toward_panel: 1,
                ..open
            };
            if self.local_feedback {
                // A local write path leaves room to bring neighboring
                // columns closer. Reserve a wider opening between pairs
                // so signals from the control cluster can change planes.
                let paired = Trial {
                    toward_panel: 2,
                    pair_columns: true,
                    ..if rear { open } else { tight }
                };
                let centered = Trial {
                    toward_panel: 0,
                    ..tight
                };
                if rear {
                    trials.extend([tight, paired, centered, open]);
                } else {
                    trials.extend([paired, tight, centered, open]);
                }
            } else if rear {
                // Leave a track for the incoming data at the rear.
                trials.extend([
                    open,
                    Trial {
                        toward_panel: 1,
                        ..open
                    },
                    tight,
                ]);
            } else {
                trials.extend([tight, open]);
            }
            trials.extend([
                Trial {
                    control_gap: 1,
                    toward_panel: 1,
                    ..open
                },
                Trial {
                    toward_panel: 0,
                    ..open
                },
            ]);
        }
        trials.extend([
            Trial {
                spacing: (2, 0, 0),
                toward_panel: 1,
                control_gap: 1,
                ..square
            },
            square,
            Trial {
                clearance: 1,
                toward_panel: 1,
                ..wide
            },
            Trial {
                toward_panel: 0,
                control_gap: 1,
                ..wide
            },
            wide,
        ]);
        trials
    }
    pub fn can_stack(&self, lower: usize, upper: usize) -> bool {
        let Some((side, word, bit)) = self.groups[lower] else {
            return false;
        };
        // Never let the dedicated line bypass an obligatory bus run.
        self.rows[1] - self.rows[0] == 2
            && self.groups[upper] == Some((side, word, bit + 1))
            && self.buses.iter().all(|bus| !bus.contains(&lower))
    }
    pub fn place(
        &self,
        g: &Graph,
        pins: &[Point],
        sizes: &[Point],
        trial: Trial,
        runs: &mut Vec<BusRun>,
    ) -> Vec<Point> {
        let mut pos = vec![(0, 0, 0); g.cells.len()];
        let rows = self
            .slots
            .iter()
            .map(|slots| 1 + (slots.len() - 1).isqrt() as i32)
            .max()
            .unwrap();
        let rows = rows + trial.extra_columns;
        let clearance = trial.clearance;
        let front = 2 + clearance;
        // Register slots are constrained to a contiguous band. Reserve
        // their full width only in rows they can occupy. Every other row
        // only has to fit the widest movable gate on either side.
        // A local hold path removes the need for a feedback column on
        // the input side. Seat the bank by the panel to shorten its clock.
        let start = |count: usize, cols: usize| {
            if self.local_feedback {
                0
            } else {
                ((rows as usize - count.div_ceil(cols)) / 2) * cols
            }
        };
        let mut widths = vec![0; rows as usize];
        for slots in &self.slots {
            let cols = slots.len().div_ceil(widths.len());
            let mut pitch = [0, 0];
            let mut count = 0;
            for slot in slots {
                let fixed = usize::from(slot[0] < g.registers.len());
                count += fixed;
                for &k in slot {
                    pitch[fixed] = pitch[fixed].max(sizes[k].0);
                }
            }
            let first = start(count, cols);
            for (i, w) in widths.iter_mut().enumerate() {
                let begin = i * cols;
                let end = begin + cols;
                if begin < first + count && end > first {
                    *w = (*w).max(pitch[1]);
                }
                if begin < first || end > first + count {
                    *w = (*w).max(pitch[0]);
                }
            }
        }
        if trial.pair_columns {
            // Keep the wide gap toward the output panel with rear
            // inputs, or toward the scalar controls with front inputs.
            for w in widths.iter_mut().skip(usize::from(g.rear)).step_by(2) {
                *w -= 1;
            }
        }
        let mut x = front;
        let columns: Vec<_> = widths
            .iter()
            .map(|w| {
                let left = x;
                x += w;
                left
            })
            .collect();
        let depth = (x - front).max(self.buses.len() as i32 + 2);
        let deep = front + depth;
        let mid = self.anchor_z;
        // Keep the highest fanout words central so the outer tracks
        // incur fewer detours. Physical order is independent of naming.
        let mut loads = vec![0usize; g.cells.len()];
        for &(u, _) in &g.edges {
            if u >= pins.len() {
                loads[u - pins.len()] += 1;
            }
        }
        let mut order: Vec<_> = (0..self.buses.len()).collect();
        order.sort_by_key(|&bus| {
            std::cmp::Reverse(self.buses[bus].iter().map(|&k| loads[k]).sum::<usize>())
        });
        let mut ranks: Vec<_> = (0..order.len()).collect();
        ranks.sort_by_key(|&i| (i.abs_diff(order.len() / 2), std::cmp::Reverse(i)));
        let mut taps = vec![None; g.cells.len()];
        for (rank, bus) in ranks.into_iter().zip(order) {
            let center = (depth - self.buses.len() as i32 + 1) / 2;
            let x = front + (center - trial.toward_panel).max(0) + rank as i32;
            let drivers = &self.buses[bus];
            let sign = if self.groups[drivers[0]].unwrap().0 == 0 {
                1
            } else {
                -1
            };
            for (bit, &k) in drivers.iter().enumerate() {
                let y = self.rows[bit];
                let start = (x, y, mid - sign * HALF);
                let finish = (x, y, mid + sign * HALF);
                taps[k] = Some((start, finish));
                runs.push(BusRun {
                    signal: g.cells[k].vid.clone(),
                    bus,
                    bit,
                    start: g.grid.at(start),
                    finish: g.grid.at(finish),
                });
            }
        }
        runs.sort_by_key(|r| (r.bus, r.bit));
        for (side, slots) in self.slots.iter().enumerate() {
            let cols = slots.len().div_ceil(rows as usize);
            let dz = slots.iter().flatten().map(|&i| sizes[i].2).max().unwrap();
            let mut sites = Vec::new();
            for i in 0..rows as usize * cols {
                let x = columns[i / cols];
                let z = if side == 0 {
                    mid - HALF - 1 - (1 + (i % cols) as i32) * dz
                } else {
                    mid + HALF + 1 + (i % cols) as i32 * dz
                };
                sites.push((x, 0, z));
            }
            // Contract each word to one movable slot. A swap moves all
            // corresponding bits together, including the holes at the ends
            // of carry chains. Weight links by their actual multiplicity.
            let mut slot_of = vec![None; g.cells.len()];
            let mut fixed = vec![false; sites.len()];
            for (id, slot) in slots.iter().enumerate() {
                for &k in slot {
                    slot_of[k] = Some(id);
                }
                fixed[id] = slot[0] < g.registers.len();
            }
            let mut links = vec![vec![]; sites.len()];
            let mut anchors = vec![vec![]; sites.len()];
            for &(from, to) in &g.edges {
                let a = from.checked_sub(pins.len());
                let b = to.checked_sub(pins.len());
                let u = a.and_then(|k| slot_of[k]);
                let v = b.and_then(|k| slot_of[k]);
                if let Some((src, dst)) = a.and_then(|k| taps[k]) {
                    if let Some(i) = u {
                        anchors[i].push(src);
                    }
                    if let Some(j) = v {
                        anchors[j].push(dst);
                    }
                } else {
                    match (u, v) {
                        (Some(i), Some(j)) if i != j => {
                            links[i].push(j);
                            links[j].push(i);
                        }
                        (Some(i), None) | (None, Some(i)) => {
                            anchors[i].push((deep + clearance, 0, mid))
                        }
                        _ => {}
                    }
                }
            }
            // Seed a contiguous register bank normal to the direction of D/Q.
            let mut free: Vec<_> = (0..sites.len()).collect();
            free.sort_by_key(|&i| (!fixed[i], i));
            let count = fixed.iter().filter(|&&v| v).count();
            free.rotate_right(start(count, cols));
            let mut cell = sites.clone();
            for (&i, &site) in free.iter().zip(&sites) {
                cell[i] = site;
            }
            let cost = |i: usize, at: Point, cell: &[Point], skip: usize| {
                let d = |p: Point| i64::from((p.0 - at.0).abs() + (p.2 - at.2).abs());
                2 * links[i]
                    .iter()
                    .filter(|&&j| j != skip)
                    .map(|&j| d(cell[j]))
                    .sum::<i64>()
                    + anchors[i].iter().copied().map(d).sum::<i64>()
            };
            for _ in 0..10 {
                let mut changed = false;
                for i in 0..cell.len() {
                    for j in i + 1..cell.len() {
                        if fixed[i] != fixed[j] {
                            continue;
                        }
                        let (a, b) = (cell[i], cell[j]);
                        let before = cost(i, a, &cell, j) + cost(j, b, &cell, i);
                        let after = cost(i, b, &cell, j) + cost(j, a, &cell, i);
                        if after < before {
                            cell.swap(i, j);
                            changed = true;
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
            for (slot, (x, _, z)) in slots.iter().zip(cell) {
                for &k in slot {
                    pos[k] = (x, self.rows[self.groups[k].unwrap().2], z);
                }
            }
        }
        // Project the constrained gates onto a virtual panel for the
        // remaining graph. Keep actual edge endpoints for orientation and
        // routing. No control cell can consume a slot in a repeated word.
        let mut anchors: Vec<_> = pins.iter().map(|p| (1, p.1, p.2)).collect();
        let mut other = Vec::new();
        let mut ids = vec![0; g.cells.len()];
        for (k, &p) in pos.iter().enumerate() {
            if self.groups[k].is_some() {
                ids[k] = anchors.len();
                anchors.push((1, p.1, p.2));
            } else {
                other.push(k)
            }
        }
        for (i, &k) in other.iter().enumerate() {
            ids[k] = anchors.len() + i;
        }
        let resolve = |v: usize| {
            if v < pins.len() {
                v
            } else {
                ids[v - pins.len()]
            }
        };
        let edges: Vec<_> = g
            .edges
            .iter()
            .map(|&(a, b)| (resolve(a), resolve(b)))
            .filter(|&(a, b)| a >= anchors.len() || b >= anchors.len())
            .collect();
        let remaining: Vec<_> = other.iter().map(|&k| sizes[k]).collect();

        let controls = if g.fixed {
            // Removing grouped cells preserves the registers-first order.
            let regs = other.iter().take_while(|&&k| k < g.registers.len()).count();
            placement::timed(&anchors, &remaining, &edges, regs, pins.len() - 1, 3)
        } else if g.rear || trial.pair_columns {
            placement::between_panels(&anchors, &remaining, &edges)
        } else {
            placement::place(&anchors, &remaining, &edges)
        };
        for (&k, (x, y, z)) in other.iter().zip(controls) {
            pos[k] = (deep + x + trial.control_gap, y, z);
        }
        pos
    }
    // Use the most frequent orientation across a word. Different LUT
    // geometries (e.g. half and full adders) vote separately.
    pub fn align(&self, g: &Graph, pos: &[Point], frames: &mut [super::orient::Frame]) {
        for slot in self.slots.iter().flatten() {
            let mut votes = BTreeMap::new();
            for &i in slot {
                let key = (g.cells[i].span, g.cells[i].pitch);
                let count = votes.entry(key).or_insert([0usize; 8]);
                let frame = frames[i];
                let k = usize::from(frame.forward.2 != 0) * 4
                    + usize::from(frame.side.0 + frame.side.2 < 0) * 2
                    + usize::from(frame.forward.0 + frame.forward.2 < 0);
                count[k] += 1;
            }
            for &i in slot {
                let count = votes[&(g.cells[i].span, g.cells[i].pitch)];
                let k = (0..8).max_by_key(|&j| count[j]).unwrap();
                frames[i] = g.cells[i].frame(pos[i], k);
            }
        }
    }
    pub fn reserve(&self, space: &mut Space, runs: &mut [BusRun]) -> Result<(), HdlError> {
        let grid = space.grid;
        // A radius of one block around each grid line is available.
        // Pack groups of at most three lanes at pitch two, leaving
        // one empty block between neighboring parallel dust lines.
        let min_x = runs.iter().map(|r| r.start.0).min().unwrap();
        let max_x = runs.iter().map(|r| r.start.0).max().unwrap() / 3;
        for run in runs {
            let rank = ((run.start.0 - min_x) / 3) as usize;
            let group = (self.buses.len() - rank / 3 * 3).min(3);
            let inset = (group / 2) as i32 - (rank % 3) as i32;
            let step = (run.finish.2 - run.start.2).signum();
            space.trunk(
                &run.signal,
                grid.lattice(run.start),
                grid.lattice(run.finish),
                inset,
            )?;
            run.start.0 += inset;
            run.finish.0 += inset;
            run.start.2 += step * 3;
            run.finish.2 -= step * 3;
        }
        // The wall is only an exclusion zone in the routing graph. All
        // reserved trunk edges remain accessible at their two ends.
        let mid = self.anchor_z;
        space.reserve(
            (3, *self.rows.iter().min().unwrap() - 6, mid - HALF + 1),
            (
                max_x + 2,
                *self.rows.iter().max().unwrap() + 6,
                mid + HALF - 1,
            ),
        );
        Ok(())
    }
}

impl LaneLayout {
    /// Infer the two regions by cutting the dataflow graph at the named
    /// buses. Each internal vector must use indexed BLIF names (e.g.
    /// `data[2]`), with the same bit numbering as the supplied anchors.
    /// Scalar control logic and disconnected words are placed separately.
    /// The driver of the first bus determines the first region.
    pub fn infer(anchors: Vec<String>, buses: Vec<Vec<String>>) -> Self {
        Self {
            anchors,
            regions: Default::default(),
            buses,
        }
    }

    fn partition(
        &self,
        g: &Graph,
        pins: usize,
        parsed: &crate::blif::Blif,
    ) -> Result<[Vec<Vec<String>>; 2], HdlError> {
        use std::collections::VecDeque;
        let width = self.anchors.len();
        let names = parsed
            .latches
            .iter()
            .map(|l| &l.output)
            .chain(parsed.nodes.iter().map(|(name, _)| name))
            .filter(|name| name.ends_with(']') && g.ranges.contains_key(*name))
            .cloned()
            .collect::<Vec<_>>();
        let mut words = crate::contract::group_ports(&names);
        words.retain(|w| !w.boolean && w.bits.len() <= width);
        // Collapse expanded LUTs and corresponding bit positions. Crossing
        // an interface toggles the side. All other edges preserve it.
        let mut owner = vec![None; g.cells.len()];
        for (id, word) in words.iter().enumerate() {
            for bit in &word.bits {
                for k in g.ranges[bit].clone() {
                    owner[k] = Some(id);
                }
            }
        }
        let mut cut = BTreeSet::new();
        let mut seeds = Vec::new();
        for bus in &self.buses {
            if bus.len() != width {
                return Err(HdlError::Layout("incorrect interface width".into()));
            }
            let mut driver = None;
            for bit in bus {
                let k = g
                    .ranges
                    .get(bit)
                    .and_then(|r| r.clone().next_back())
                    .ok_or_else(|| HdlError::Layout(format!("missing interface signal {bit}")))?;
                let id = owner[k].ok_or_else(|| {
                    HdlError::Layout(format!("expected an indexed vector at {bit}"))
                })?;
                if driver.replace(id).is_some_and(|s| s != id) {
                    return Err(HdlError::Layout("mixed words on the same interface".into()));
                }
                cut.insert(k);
            }
            seeds.push(driver.unwrap());
        }
        let mut adj = vec![vec![]; words.len()];
        for &(a, b) in &g.edges {
            if a < pins || b < pins {
                continue;
            }
            let (Some(u), Some(v)) = (owner[a - pins], owner[b - pins]) else {
                continue;
            };
            let flip = usize::from(cut.contains(&(a - pins)));
            adj[u].push((v, flip));
            adj[v].push((u, flip));
        }
        let mut side = vec![None; words.len()];
        for seed in seeds {
            if side[seed].is_some() {
                continue;
            }
            let mut queue = VecDeque::from([(seed, 0usize)]);
            while let Some((i, s)) = queue.pop_front() {
                if let Some(old) = side[i] {
                    if old != s {
                        return Err(HdlError::Layout(format!(
                            "inconsistent interface at word {}. Specify both regions explicitly",
                            words[i].name
                        )));
                    }
                    continue;
                }
                side[i] = Some(s);
                for &(j, flip) in &adj[i] {
                    queue.push_back((j, s ^ flip));
                }
            }
        }
        let mut regions = [Vec::new(), Vec::new()];
        for (mut word, s) in words.into_iter().zip(side) {
            if let Some(id) = s {
                word.bits.resize(width, String::new());
                regions[id].push(word.bits);
            }
        }
        // Place the internal words of a combinational region before its
        // bus terminals. Preserve the order of stateful groups, where outputs
        // and feedback inputs are interleaved.
        for region in &mut regions {
            if !region
                .iter()
                .any(|w| g.ranges[&w[0]].start < parsed.latches.len())
            {
                region.sort_by_key(|w| cut.contains(&(g.ranges[&w[0]].end - 1)));
            }
        }
        Ok(regions)
    }
}

// Concrete of each colour has identical electrical behaviour. Mark the
// actual spans in the exported schematic, independent of any viewer.
pub(super) fn mark_runs(build: &mut crate::Build, runs: &[BusRun]) -> Result<(), HdlError> {
    const SUPPORTS: [&str; 6] = [
        "minecraft:yellow_concrete",
        "minecraft:orange_concrete",
        "minecraft:magenta_concrete",
        "minecraft:cyan_concrete",
        "minecraft:lime_concrete",
        "minecraft:pink_concrete",
    ];
    for run in runs {
        let (x, y, a) = run.start;
        let b = run.finish.2;
        for z in a.min(b)..=a.max(b) {
            let support = build
                .cells
                .get_mut(&(x, y - 1, z))
                .filter(|v| *v == "minecraft:light_gray_concrete")
                .ok_or_else(|| {
                    HdlError::Layout(format!(
                        "missing support for {} at ({x},{y},{z})",
                        run.signal
                    ))
                })?;
            *support = SUPPORTS[run.bus % SUPPORTS.len()].into();
        }
    }
    Ok(())
}
