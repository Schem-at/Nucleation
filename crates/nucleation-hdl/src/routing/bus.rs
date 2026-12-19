use super::{BoardRouter, Dir, NetTiming, TowerEndpoints, DEFAULT_SPAN};
use crate::{hardware::Point, HdlError};

/// Pin locations for a vertical word split into equal groups with extra
/// routing clearance at group boundaries. The final group may be partial.
pub fn stacked_pins(
    origin: Point,
    width: u16,
    pitch: u16,
    group_bits: u16,
    group_pitch: u16,
) -> Result<Vec<Point>, HdlError> {
    if width == 0
        || group_bits == 0
        || pitch < 2
        || u32::from(group_pitch) < u32::from(group_bits) * u32::from(pitch)
    {
        return Err(err(
            "need a nonempty stack, pitch >= 2 and group_pitch >= group_bits * pitch",
        ));
    }
    (0..width)
        .map(|i| {
            let y = i64::from(origin.1)
                + i64::from(i / group_bits) * i64::from(group_pitch)
                + i64::from(i % group_bits) * i64::from(pitch);
            Ok((
                origin.0,
                i32::try_from(y).map_err(|_| err("stack height overflow"))?,
                origin.2,
            ))
        })
        .collect()
}

/// Explicit stubs or a corridor pin the geometry. Otherwise search both sides.
#[derive(Default, Debug, Clone)]
pub struct BusOptions {
    /// Pinned Z corridor.
    pub z_lane: Option<i32>,
    /// Signed departure offset.
    pub x_stub_out: Option<i32>,
    /// Signed approach offset.
    pub x_stub_in: Option<i32>,
    /// Dust refresh threshold.
    pub span: Option<usize>,
    /// Maximum permitted lane delay.
    pub max_delay_gt: Option<u32>,
    /// Maximum permitted spread in game ticks.
    pub max_skew_gt: Option<u32>,
    /// Use top slabs between two new, flat dust lanes at pitch two.
    pub slab_separators: bool,
    /// Optional flat-lane supports, one for the bundle or one per bit.
    /// Prefer colored concrete. Glass and top slabs are explicit options.
    /// A solid color never overrides glass required for wiring below.
    pub supports: Vec<String>,
}

/// A complete candidate. Install by moving router into the board after inspection.
pub struct BusPlan {
    /// Fully routed board.
    pub router: BoardRouter,
    /// Chosen waypoints, in lane order.
    pub paths: Vec<Vec<Point>>,
    /// Timing breakdown for each lane.
    pub timings: Vec<NetTiming>,
    /// Distinct bundles tried.
    pub attempted: usize,
    /// Bundles passing all checks.
    pub feasible: usize,
    /// Slowest lane, in game ticks.
    pub max_delay_gt: u32,
    /// Difference between slowest and fastest lanes.
    pub skew_gt: u32,
    /// Total repeater count.
    pub repeaters: usize,
    /// Total routed length.
    pub length: usize,
    /// Number of flat dust-to-dust lane separators made from top slabs.
    pub separators: usize,
}

fn err(msg: impl Into<String>) -> HdlError {
    HdlError::Layout(msg.into())
}

// Preserve the number of isolation devices. Each delay-1 endpoint can
// absorb up to three more redstone ticks. A one-step lane has one device.
fn compensate(router: &mut BoardRouter, ends: [Point; 2], extra_gt: u32) -> Result<(), HdlError> {
    let mut ticks = extra_gt / 2;
    for (i, p) in ends.iter().enumerate() {
        if ticks == 0 || (i == 1 && ends[0] == *p) {
            break;
        }
        let rep = router
            .tile
            .build
            .cells
            .get_mut(p)
            .ok_or_else(|| err("missing endpoint repeater"))?;
        if !rep.starts_with("minecraft:repeater[") || !rep.contains("delay=1") {
            return Err(err(format!("unexpected endpoint at {p:?}")));
        }
        let extra = ticks.min(3);
        *rep = rep.replace("delay=1", &format!("delay={}", 1 + extra));
        ticks -= extra;
    }
    if ticks != 0 {
        return Err(err(format!(
            "endpoint repeaters cannot compensate {extra_gt} gt"
        )));
    }
    Ok(())
}

impl BoardRouter {
    /// Search whole equal-Y bundles in stable order. No lane is published on failure.
    pub fn plan_bus(
        &self,
        prefix: &str,
        from: &[Point],
        to: &[Point],
        opt: &BusOptions,
    ) -> Result<BusPlan, HdlError> {
        if from.is_empty() || from.len() != to.len() || prefix.is_empty() {
            return Err(err("need a prefix and equal, nonempty bus widths"));
        }
        for (i, (a, b)) in from.iter().zip(to).enumerate() {
            if a.1 != b.1 {
                return Err(err(format!(
                    "bit {i} changes Y; use vertical_bus for glass rises or spiral drops"
                )));
            }
            if a == b {
                return Err(err(format!("bit {i} has identical endpoints")));
            }
            if self.timing.get(&format!("{prefix}_{i}")).is_some() {
                return Err(err(format!("net {prefix}_{i} already routed")));
            }
        }
        if !opt.supports.is_empty()
            && (opt.slab_separators
                || (opt.supports.len() != 1 && opt.supports.len() != from.len()))
        {
            return Err(err(
                "use one support or one per lane, without slab_separators",
            ));
        }
        let supports = opt
            .supports
            .iter()
            .map(|s| {
                let block = s.strip_prefix("minecraft:").unwrap_or(s);
                if block == "glass" {
                    return Ok(super::GLASS.to_string());
                }
                if block == "top_slab" || block == "smooth_stone_slab[type=top,waterlogged=false]" {
                    return Ok(
                        "minecraft:smooth_stone_slab[type=top,waterlogged=false]".to_string()
                    );
                }
                if let Some(color) = block
                    .strip_suffix("_concrete")
                    .or_else(|| block.strip_suffix("_stained_glass"))
                {
                    if matches!(
                        color,
                        "white"
                            | "orange"
                            | "magenta"
                            | "light_blue"
                            | "yellow"
                            | "lime"
                            | "pink"
                            | "gray"
                            | "light_gray"
                            | "cyan"
                            | "purple"
                            | "blue"
                            | "brown"
                            | "green"
                            | "red"
                            | "black"
                    ) {
                        return Ok(format!("minecraft:{block}"));
                    }
                }
                Err(err(format!("invalid flat bus support {s:?}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let fixed = opt.z_lane.is_some() || opt.x_stub_out.is_some() || opt.x_stub_in.is_some();
        let span = opt.span.unwrap_or(DEFAULT_SPAN);
        let mut choices = vec![(2, opt.z_lane)];
        if !fixed {
            // Shift the dogleg before adding wire. Then try paired outside channels.
            let lo = from.iter().chain(to).map(|p| p.2).min().unwrap();
            let hi = from.iter().chain(to).map(|p| p.2).max().unwrap();
            for stub in [3, 4, 6, 8, 12] {
                choices.push((stub, None));
            }
            for offset in [2, 3, 4, 6, 8, 12, 16] {
                choices.push((2, lo.checked_sub(offset)));
                choices.push((2, hi.checked_add(offset)));
            }
        }
        let baseline = self.check_crosstalk();
        let mut seen = std::collections::BTreeSet::new();
        let mut best: Option<BusPlan> = None;
        let mut feasible = 0;
        let mut reasons = Vec::new();
        let mut budget_failure = None;
        for (stub, lane) in choices {
            let mut paths = Vec::new();
            for (&a, &b) in from.iter().zip(to) {
                let mut path = vec![a];
                let dir = if fixed || b.0 >= a.0 { 1 } else { -1 };
                if lane.is_some() || (a.2 != b.2 && (fixed || a.0 != b.0)) {
                    let out =
                        a.0.checked_add(opt.x_stub_out.unwrap_or(stub * dir))
                            .ok_or_else(|| err("source stub overflow"))?;
                    let z = lane.unwrap_or(b.2);
                    path.extend([(out, a.1, a.2), (out, a.1, z)]);
                    if lane.is_some() {
                        let input =
                            b.0.checked_add(opt.x_stub_in.unwrap_or(-stub * dir))
                                .ok_or_else(|| err("destination stub overflow"))?;
                        path.extend([(input, b.1, z), (input, b.1, b.2)]);
                    }
                }
                path.push(b);
                path.dedup();
                paths.push(path);
            }
            if !seen.insert(paths.clone()) {
                continue;
            }
            let mut trial = self.clone();
            let routed: Result<Vec<_>, _> = paths
                .iter()
                .enumerate()
                .map(|(i, p)| trial.path_with_span(&format!("{prefix}_{i}"), p, true, true, span))
                .collect();
            let mut timings = match routed {
                Ok(t) => t,
                Err(e) => {
                    reasons.push(e.to_string());
                    continue;
                }
            };
            let mut separators = 0;
            if !supports.is_empty() {
                for (i, path) in paths.iter().enumerate() {
                    for segment in path.windows(2) {
                        let [(x, y, z), (a, _, b)] = [segment[0], segment[1]];
                        let (dx, dz) = ((a - x).signum(), (b - z).signum());
                        for step in 1..=(a - x).abs() + (b - z).abs() {
                            let floor = (x + step * dx, y - 1, z + step * dz);
                            if !self.tile.build.cells.contains_key(&floor) {
                                if let Some(cell) = trial.tile.build.cells.get_mut(&floor) {
                                    let material = &supports[i % supports.len()];
                                    if cell != super::GLASS || !material.ends_with("_concrete") {
                                        cell.clone_from(material);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if opt.slab_separators {
                // Only change floors sandwiched between dust from this bundle.
                // Stay clear of endpoint repeaters, other nets and all descents.
                let cells = &mut trial.tile.build.cells;
                let names: std::collections::BTreeSet<_> =
                    timings.iter().map(|t| t.name.as_str()).collect();
                let labels = &trial.tile.build.labels;
                for (&(x, y, z), label) in labels {
                    if !names.contains(label.as_str())
                        || self.tile.build.cells.contains_key(&(x, y, z))
                    {
                        continue;
                    }
                    let lower = (x, y - 2, z);
                    if !self.tile.build.cells.contains_key(&lower)
                        && labels
                            .get(&lower)
                            .is_some_and(|l| names.contains(l.as_str()))
                        && cells
                            .get(&lower)
                            .is_some_and(|b| b.starts_with("minecraft:redstone_wire"))
                    {
                        cells.insert(
                            (x, y - 1, z),
                            "minecraft:smooth_stone_slab[type=top,waterlogged=false]".to_string(),
                        );
                        separators += 1;
                    }
                }
            }
            let max_delay_gt = timings.iter().map(|t| t.delay_gt).max().unwrap();
            if let Some(limit) = opt.max_skew_gt {
                // Tight skew is opt-in. Never add delay to an unconstrained bundle.
                let floor = max_delay_gt.saturating_sub(limit);
                for (t, path) in timings.iter_mut().zip(&paths) {
                    if t.delay_gt >= floor {
                        continue;
                    }
                    let extra = (floor - t.delay_gt).div_ceil(2) * 2;
                    let (x, y, z) = path[0];
                    let first = (
                        x + (path[1].0 - x).signum(),
                        y,
                        z + (path[1].2 - z).signum(),
                    );
                    if compensate(&mut trial, [*path.last().unwrap(), first], extra).is_err() {
                        // The skew check below discards this entire trial.
                        break;
                    }
                    t.delay_gt += extra;
                    trial.timing.record(t.clone());
                }
            }
            let skew_gt = max_delay_gt - timings.iter().map(|t| t.delay_gt).min().unwrap();
            if opt.max_delay_gt.is_some_and(|m| max_delay_gt > m)
                || opt.max_skew_gt.is_some_and(|m| skew_gt > m)
            {
                budget_failure.get_or_insert(format!(
                    "delay {max_delay_gt} gt, skew {skew_gt} gt exceeds budget"
                ));
                continue;
            }
            if let Some(issue) = trial
                .check_crosstalk()
                .iter()
                .find(|i| !baseline.contains(i))
            {
                reasons.push(issue.message.clone());
                continue;
            }
            feasible += 1;
            let repeaters = timings.iter().map(|t| t.repeaters).sum();
            let length = timings.iter().map(|t| t.length).sum();
            if let Some(b) = &best {
                if (max_delay_gt, skew_gt, repeaters, length)
                    >= (b.max_delay_gt, b.skew_gt, b.repeaters, b.length)
                {
                    continue;
                }
            }
            let straight = paths.iter().all(|p| p.len() == 2);
            best = Some(BusPlan {
                router: trial,
                separators,
                paths,
                timings,
                attempted: 0,
                feasible: 0,
                max_delay_gt,
                skew_gt,
                repeaters,
                length,
            });
            if straight && skew_gt == 0 {
                break;
            }
        }
        let mut result = best.ok_or_else(|| {
            err(format!(
                "bus {prefix}: no feasible route in {} candidates: {}",
                seen.len(),
                budget_failure.unwrap_or_else(|| reasons
                    .into_iter()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join("; "))
            ))
        })?;
        result.attempted = seen.len();
        result.feasible = feasible;
        Ok(result)
    }

    /// Each lane is (shaft x, shaft z, source y, sink y). Equalize the existing
    /// entry/exit repeaters without adding devices or changing polarity.
    pub fn vertical_bus(
        &mut self,
        prefix: &str,
        lanes: &[(i32, i32, i32, i32)],
        entry: Dir,
        exit: Dir,
    ) -> Result<Vec<TowerEndpoints>, HdlError> {
        if lanes.is_empty() || prefix.is_empty() {
            return Err(err("need a prefix and vertical lanes"));
        }
        let mut trial = self.clone();
        let mut towers = Vec::new();
        for (i, &(x, z, a, b)) in lanes.iter().enumerate() {
            let name = format!("{prefix}_{i}");
            if trial.timing.get(&name).is_some() {
                return Err(err(format!("net {name} already routed")));
            }
            towers.push(if b > a {
                trial.glass_tower_up(&name, x, z, a, b, entry, exit)?
            } else {
                trial.spiral_drop_down(&name, x, z, a, b, entry, exit)?
            });
        }
        let baseline = self.check_crosstalk();
        if let Some(issue) = trial
            .check_crosstalk()
            .iter()
            .find(|i| !baseline.contains(i))
        {
            return Err(err(&issue.message));
        }
        let target = towers.iter().map(|t| t.delay_gt).max().unwrap();
        for (i, t) in towers.iter_mut().enumerate() {
            let inner = |p: Point, d: Dir| {
                let (dx, dz) = d.delta();
                (p.0 - dx, p.1, p.2 - dz)
            };
            compensate(
                &mut trial,
                [inner(t.exit, exit), inner(t.entry, entry)],
                target - t.delay_gt,
            )
            .map_err(|e| err(format!("vertical lane {i}: {e}")))?;
            trial
                .timing
                .add_equalization(&format!("{prefix}_{i}"), 0, target - t.delay_gt);
            t.delay_gt = target;
        }
        *self = trial;
        Ok(towers)
    }
}
