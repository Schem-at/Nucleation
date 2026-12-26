//! Route finding + path emission (port of `router.py`'s `Router`).
//!
//! `route` is single-net A* with the design rules; `route_all` is the
//! negotiated-congestion entry point (PathFinder with full-footprint sharing,
//! electrical-clearance halos, and escalating penalties). Emission lays dust,
//! sturdy supports (preserving existing transparent supports like glass/top
//! slabs), look-ahead optimal repeaters, torch-ladder climbs, and 0-tick glass
//! upward towers, transactionally.

use crate::blocks::{self, DUST, TORCH};
use crate::budget::SignalBudget;
use crate::fabric::{CompiledFabric, NetSpec, RMove, RedstoneFabric, H_MOVES};
use crate::region::RoutingRegion;
use crate::via::{ViaKind, ViaRegistry};
use crate::workspace::{Collision, Workspace};
use pnr_core::astar::{route as astar_route, PathStep, RouteRequest};
use pnr_core::congestion::{self, CongestionOpts, NetReq};
use pnr_core::fabric::RouteCtx;
use pnr_core::{Aabb, Pos};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

/// A completed route.
#[derive(Clone, Debug)]
pub struct RouteResult {
    /// Number of path cells (including source and destination).
    pub cells: usize,
    /// The routed path positions, source first.
    pub path: Vec<Pos>,
}

/// Routing failure.
#[derive(Clone, Debug)]
pub enum RouteError {
    /// Pre-flight check rejected an invalid/blocked endpoint in `<1ms`.
    InvalidEndpoint {
        /// The net's label.
        label: String,
        /// Role of the pin (`"src"` or `"dst"`).
        role: String,
        /// The offending cell coordinate.
        pos: Pos,
        /// Human-readable actionable explanation.
        reason: String,
    },
    /// No legal path within the iteration budget.
    NoPath {
        /// The net's label.
        label: String,
        /// Route source.
        src: Pos,
    },
    /// Emission hit an occupied cell (a design-rule gap; the transaction
    /// was rolled back).
    Emit(Collision),
    /// `route_all` negotiation failed.
    Congestion {
        /// Labels that could not be routed.
        unrouted: Vec<String>,
        /// Cells still contested when the round budget ran out.
        contested: Vec<Pos>,
    },
    /// A bus-level request was ill-formed (width/form mismatch no pivot
    /// tile covers).
    Bus(String),
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RouteError::InvalidEndpoint {
                label,
                role,
                pos,
                reason,
            } => write!(
                f,
                "{label} {role} ({},{},{}): {reason}",
                pos.x, pos.y, pos.z
            ),
            RouteError::NoPath { label, src } => write!(
                f,
                "no path for '{label}' from ({},{},{})",
                src.x, src.y, src.z
            ),
            RouteError::Emit(c) => write!(
                f,
                "cell collision at ({},{},{}): existing {} vs {}",
                c.at.x, c.at.y, c.at.z, c.existing, c.placing
            ),
            RouteError::Congestion {
                unrouted,
                contested,
            } => write!(
                f,
                "congestion did not converge (unrouted {:?}, {} contested cells)",
                unrouted,
                contested.len()
            ),
            RouteError::Bus(msg) => write!(f, "bus error: {msg}"),
        }
    }
}

/// One net for `route_all`.
#[derive(Clone, Debug)]
pub struct NetRoute {
    /// Source cell (must be on the net already, typically a port).
    pub src: Pos,
    /// Target cells; reaching any completes the route. When joining the
    /// net to itself, exclude the source's own side (see
    /// `RouteRequest::to_net_excluding` provenance).
    pub dsts: Vec<Pos>,
    /// Net label.
    pub label: String,
    /// Friendly labels (deliberately the same electrical net).
    pub friendly: Vec<String>,
}

/// The router: rules + moves + budget, applied to a workspace.
#[derive(Clone, Debug)]
pub struct RedstoneRouter {
    /// Signal budget (stair cap, refresh interval).
    pub budget: SignalBudget,
    /// Via templates available to the move generator.
    pub vias: ViaRegistry,
    /// Footprint bounds (cells must not route outside them).
    pub bounds: Option<Aabb>,
    /// Optional region constraints.
    pub region: Option<RoutingRegion>,
    /// Weighted-A* heuristic weight as `num/den` (default 13/10 = 1.3).
    pub eps: (u32, u32),
    /// A* iteration cap.
    pub max_iter: usize,
    /// Negotiation options for `route_all`.
    pub congestion: CongestionOpts,
}

impl Default for RedstoneRouter {
    fn default() -> Self {
        RedstoneRouter {
            budget: SignalBudget::default(),
            vias: ViaRegistry::default(),
            bounds: None,
            region: None,
            eps: (13, 10),
            max_iter: 1_200_000,
            congestion: CongestionOpts::default(),
        }
    }
}

impl RedstoneRouter {
    /// A router with default rules, budget and the torch-ladder via.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable 0-tick 2x1 glass upward towers alongside the 1x1 torch ladder.
    pub fn with_glass_towers(mut self) -> Self {
        self.vias = ViaRegistry::with_glass_tower();
        self
    }

    fn request(&self, src: Pos, dsts: BTreeSet<Pos>) -> RouteRequest {
        RouteRequest {
            src,
            dsts,
            eps_num: self.eps.0,
            eps_den: self.eps.1,
            max_iter: self.max_iter,
        }
    }

    fn spec(label: &str, friendly: &[String]) -> NetSpec {
        NetSpec {
            label: label.to_string(),
            friendly: friendly.iter().cloned().collect(),
        }
    }

    /// Pre-flight check a single net's endpoints against `fabric`.
    /// Returns the filtered valid destination set, or an immediate actionable
    /// `RouteError::InvalidEndpoint` before A* starts.
    fn preflight_net(
        fabric: &RedstoneFabric<'_>,
        src: Pos,
        dsts: &[Pos],
        spec: &NetSpec,
    ) -> Result<BTreeSet<Pos>, RouteError> {
        if dsts.is_empty() {
            return Err(RouteError::InvalidEndpoint {
                label: spec.label.clone(),
                role: "dst".to_string(),
                pos: src,
                reason: "no destination positions specified".to_string(),
            });
        }
        let ok = spec.ok_labels();
        if let Err(reason) = fabric.diagnose_dust(src, &ok) {
            return Err(RouteError::InvalidEndpoint {
                label: spec.label.clone(),
                role: "src".to_string(),
                pos: src,
                reason,
            });
        }
        let mut valid_dsts = BTreeSet::new();
        let mut first_err: Option<(Pos, String)> = None;
        for &d in dsts {
            match fabric.diagnose_dust(d, &ok) {
                Ok(()) => {
                    valid_dsts.insert(d);
                }
                Err(reason) => {
                    if first_err.is_none() {
                        first_err = Some((d, reason));
                    }
                }
            }
        }
        if valid_dsts.is_empty() {
            let (pos, reason) = first_err.unwrap();
            return Err(RouteError::InvalidEndpoint {
                label: spec.label.clone(),
                role: "dst".to_string(),
                pos,
                reason,
            });
        }
        Ok(valid_dsts)
    }

    /// Route one net from `src` to `dst` and emit it. Transactional: on any
    /// failure the workspace is untouched.
    pub fn route(
        &self,
        ws: &mut Workspace,
        src: Pos,
        dst: Pos,
        label: &str,
        friendly: &[String],
    ) -> Result<RouteResult, RouteError> {
        self.route_to_net(ws, src, &[dst], label, friendly)
    }

    /// Route from `src` to ANY of `dsts` (multi-terminal joining) and emit.
    pub fn route_to_net(
        &self,
        ws: &mut Workspace,
        src: Pos,
        dsts: &[Pos],
        label: &str,
        friendly: &[String],
    ) -> Result<RouteResult, RouteError> {
        let specs = [Self::spec(label, friendly)];
        let path = {
            let fabric = self.fabric(ws, &specs);
            let valid_dsts = Self::preflight_net(&fabric, src, dsts, &specs[0])?;
            let compiled = CompiledFabric::compile(&fabric);
            let req = self.request(src, valid_dsts.clone());
            // Run a fast bounded A* probe first; if it doesn't finish quickly,
            // run the <0.1ms pocket reachability check before committing to the
            // full iteration budget!
            let probe_cap = self.max_iter.min(512);
            let probe_req = RouteRequest {
                max_iter: probe_cap,
                ..req.clone()
            };
            if let Some(p) = astar_route(&compiled, &probe_req, &RouteCtx { net: 0 }, &|_| 0) {
                Some(p)
            } else {
                if let Err(reason) = compiled.fast_reachability_check(src, &valid_dsts, 0, 64) {
                    let err_pos = if reason.starts_with("destination") && valid_dsts.len() == 1 {
                        *valid_dsts.iter().next().unwrap()
                    } else {
                        src
                    };
                    return Err(RouteError::InvalidEndpoint {
                        label: label.to_string(),
                        role: if err_pos == src { "src" } else { "dst" }.to_string(),
                        pos: err_pos,
                        reason,
                    });
                }
                if probe_cap < self.max_iter {
                    astar_route(&compiled, &req, &RouteCtx { net: 0 }, &|_| 0)
                } else {
                    None
                }
            }
        }
        .ok_or_else(|| RouteError::NoPath {
            label: label.to_string(),
            src,
        })?;
        ws.begin();
        match self.emit(ws, &path, label) {
            Ok(()) => {
                ws.commit();
                Ok(RouteResult {
                    cells: path.len(),
                    path: path.iter().map(|s| s.pos).collect(),
                })
            }
            Err(c) => {
                ws.rollback();
                // If a single-net route self-collided (looped its own support onto
                // its own dust), retry once penalizing the collision cell.
                let retry_path = {
                    let fabric = self.fabric(ws, &specs);
                    let valid_dsts = Self::preflight_net(&fabric, src, dsts, &specs[0])?;
                    let compiled = CompiledFabric::compile(&fabric);
                    let req = self.request(src, valid_dsts);
                    let bad = c.at;
                    let bad_up = bad.offset(0, 1, 0);
                    astar_route(&compiled, &req, &RouteCtx { net: 0 }, &|p| {
                        if p == bad || p == bad_up { 200 } else { 0 }
                    })
                };
                if let Some(rp) = retry_path {
                    ws.begin();
                    if self.emit(ws, &rp, label).is_ok() {
                        ws.commit();
                        return Ok(RouteResult {
                            cells: rp.len(),
                            path: rp.iter().map(|s| s.pos).collect(),
                        });
                    }
                    ws.rollback();
                }
                Err(RouteError::Emit(c))
            }
        }
    }

    /// Route all nets with negotiated congestion, then emit them in order.
    /// Tracks full physical footprints (dust, supports, via columns), soft
    /// electrical-clearance halos, and inter-net electrical/support conflicts.
    pub fn route_all(
        &self,
        ws: &mut Workspace,
        nets: &[NetRoute],
    ) -> Result<Vec<RouteResult>, RouteError> {
        let specs: Vec<NetSpec> = nets
            .iter()
            .map(|n| Self::spec(&n.label, &n.friendly))
            .collect();
        let paths = {
            let fabric = self.fabric(ws, &specs);
            let mut valid_dsts_per_net = Vec::with_capacity(nets.len());
            let mut pin_keepouts = Vec::with_capacity(nets.len() * 2);
            for (i, n) in nets.iter().enumerate() {
                let dsts = Self::preflight_net(&fabric, n.src, &n.dsts, &specs[i])?;
                pin_keepouts.push((i, n.src));
                if dsts.len() == 1 {
                    pin_keepouts.push((i, *dsts.iter().next().unwrap()));
                }
                valid_dsts_per_net.push(dsts);
            }

            // Center-out net ordering prevents outer lanes of a wide bus from
            // hugging an obstacle wall and trapping inner lanes behind them.
            let mut order: Vec<usize> = (0..nets.len()).collect();
            if nets.len() >= 3 {
                let n_f = nets.len() as i64;
                let sum_x: i64 = nets.iter().map(|n| n.src.x as i64).sum();
                let sum_z: i64 = nets.iter().map(|n| n.src.z as i64).sum();
                order.sort_by_key(|&i| {
                    let dx = nets[i].src.x as i64 * n_f - sum_x;
                    let dz = nets[i].src.z as i64 * n_f - sum_z;
                    (dx * dx + dz * dz, i)
                });
            }

            let vias = &self.vias;
            let fp_fn = |path: &[PathStep<RMove>]| path_physical_footprint(path, vias);
            let dust_fn = |path: &[PathStep<RMove>]| path_dust_cells(path, vias);
            let conflict_fn =
                |all: &BTreeMap<usize, Vec<PathStep<RMove>>>| path_conflicts(all, vias);

            // Fast 2D planar pass first when every net shares the same elevation:
            // eliminates 3D StairMem state-space blowup on flat buses & lateral
            // detours (~100x faster), falling through in <2ms if 3D bridging is
            // actually required.
            let planar_res = if let Some(b) = self.bounds {
                let y0 = nets.first().map(|n| n.src.y);
                if let Some(y0) = y0.filter(|&y| {
                    y >= b.min.y
                        && y <= b.max.y
                        && nets.iter().enumerate().all(|(i, n)| {
                            n.src.y == y && valid_dsts_per_net[i].iter().any(|d| d.y == y)
                        })
                }) {
                    let planar_bounds = Aabb::new(
                        Pos::new(b.min.x, y0, b.min.z),
                        Pos::new(b.max.x, y0, b.max.z),
                    );
                    let planar_fabric = RedstoneFabric {
                        bounds: Some(planar_bounds),
                        ..fabric
                    };
                    let planar_compiled =
                        CompiledFabric::compile_with_pins(&planar_fabric, &pin_keepouts);
                    let planar_cap = self.max_iter.min(12_000);
                    let planar_reqs: Vec<NetReq> = order
                        .iter()
                        .map(|&i| {
                            let mut req = self.request(
                                nets[i].src,
                                valid_dsts_per_net[i]
                                    .iter()
                                    .copied()
                                    .filter(|d| d.y == y0)
                                    .collect(),
                            );
                            req.max_iter = planar_cap;
                            NetReq { net: i, req }
                        })
                        .collect();
                    let planar_opts = CongestionOpts {
                        max_rounds: self.congestion.max_rounds.min(16),
                        ..self.congestion.clone()
                    };
                    congestion::route_all_with_hooks(
                        &planar_compiled,
                        &planar_reqs,
                        &planar_opts,
                        &fp_fn,
                        &dust_fn,
                        &conflict_fn,
                    )
                    .ok()
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(p) = planar_res {
                Ok(p)
            } else {
                let compiled = CompiledFabric::compile_with_pins(&fabric, &pin_keepouts);
                let reqs: Vec<NetReq> = order
                    .iter()
                    .map(|&i| NetReq {
                        net: i,
                        req: self.request(nets[i].src, valid_dsts_per_net[i].clone()),
                    })
                    .collect();
                match congestion::route_all_with_hooks(
                    &compiled,
                    &reqs,
                    &self.congestion,
                    &fp_fn,
                    &dust_fn,
                    &conflict_fn,
                ) {
                    Ok(p) => Ok(p),
                    Err(e) => {
                        // Check if any unrouted net is provably boxed-in to surface
                        // an actionable InvalidEndpoint diagnostic.
                        for &ui in &e.unrouted {
                            let n = &nets[ui];
                            if let Err(reason) = compiled.fast_reachability_check(
                                n.src,
                                &valid_dsts_per_net[ui],
                                ui,
                                64,
                            ) {
                                let err_pos = if reason.starts_with("destination")
                                    && valid_dsts_per_net[ui].len() == 1
                                {
                                    *valid_dsts_per_net[ui].iter().next().unwrap()
                                } else {
                                    n.src
                                };
                                return Err(RouteError::InvalidEndpoint {
                                    label: n.label.clone(),
                                    role: if err_pos == n.src { "src" } else { "dst" }.to_string(),
                                    pos: err_pos,
                                    reason,
                                });
                            }
                        }
                        Err(RouteError::Congestion {
                            unrouted: e.unrouted.iter().map(|i| nets[*i].label.clone()).collect(),
                            contested: e.contested,
                        })
                    }
                }
            }
        }?;
        ws.begin();
        let mut out = Vec::new();
        for (i, n) in nets.iter().enumerate() {
            let path = &paths[&i];
            if let Err(c) = self.emit(ws, path, &n.label) {
                ws.rollback();
                return Err(RouteError::Emit(c));
            }
            out.push(RouteResult {
                cells: path.len(),
                path: path.iter().map(|s| s.pos).collect(),
            });
        }
        ws.commit();
        Ok(out)
    }

    fn fabric<'a>(&'a self, ws: &'a Workspace, specs: &'a [NetSpec]) -> RedstoneFabric<'a> {
        RedstoneFabric {
            ws,
            nets: specs,
            bounds: self.bounds,
            region: self.region.as_ref(),
            budget: self.budget,
            vias: &self.vias,
        }
    }

    /// Lay a found path into the workspace using look-ahead optimal repeater
    /// placement, sturdy support preservation (glass/top slabs), torch ladders,
    /// and 0-tick glass upward towers.
    fn emit(
        &self,
        ws: &mut Workspace,
        path: &[PathStep<RMove>],
        label: &str,
    ) -> Result<(), Collision> {
        let refresh = self.budget.refresh;
        let max_reach = (self.budget.full as u32).saturating_sub(1); // 14 (15 -> 1)
        let n = path.len();

        // Precompute which path indices can legally host a repeater, and the
        // signal decay cost of each step.
        let mut can_repeat = vec![false; n];
        let mut step_decay = vec![1u32; n];
        let mut resets_signal = vec![false; n];

        for i in 0..n {
            let p = path[i].pos;
            if let Some(RMove::Climb { via, .. }) = &path[i].tag {
                let t = self.vias.get(*via);
                match t.kind {
                    ViaKind::TorchLadder => {
                        step_decay[i] = 0;
                        resets_signal[i] = true;
                    }
                    ViaKind::GlassTower { rise } => {
                        step_decay[i] = rise as u32;
                    }
                }
                continue;
            }
            if ws.get(p).is_some_and(blocks::is_dust) {
                continue;
            }
            if i > 0 && i + 1 < n {
                let pr = path[i - 1].pos;
                let nx = &path[i + 1];
                let np = nx.pos;
                let straight = pr.y == p.y
                    && p.y == np.y
                    && ((pr.x == p.x && p.x == np.x) || (pr.z == p.z && p.z == np.z))
                    && !matches!(nx.tag, Some(RMove::Climb { .. }));
                if straight {
                    let sup = p.offset(0, -1, 0);
                    let sup_ok = ws.get(sup).is_none() || ws.sturdy_up_at(sup);
                    can_repeat[i] = sup_ok;
                }
            }
        }

        // For each index i, compute signal decay from i to the next repeater
        // candidate, torch ladder cap, or path end.
        let mut dist_to_next = vec![0u32; n];
        for (i, slot) in dist_to_next.iter_mut().enumerate() {
            let mut acc = 0u32;
            for j in (i + 1)..n {
                if resets_signal[j] {
                    // Torch ladder needs signal > 0 at its entry cell (1 step past j-1).
                    acc += 1;
                    break;
                }
                acc += step_decay[j];
                if can_repeat[j] {
                    break;
                }
            }
            *slot = acc;
        }

        let mut since: u32 = 0;
        for (i, step) in path.iter().enumerate() {
            let p = step.pos;
            if let Some(RMove::Climb { dx, dz, via }) = &step.tag {
                let t = self.vias.get(*via).clone();
                let prev = path[i - 1].pos;
                match t.kind {
                    ViaKind::TorchLadder => {
                        // Fresh dead-end entry dust pointing into the solid base.
                        let entry = prev.offset(*dx, 0, *dz);
                        ws.support(entry.offset(0, -1, 0), "route")?;
                        ws.put(entry, DUST)?;
                        ws.set_label(entry, label);
                        // Verified template: base, torch, block, torch, cap.
                        for k in 0..=t.torches as i32 {
                            ws.stone(Pos::new(p.x, prev.y + 2 * k, p.z), "route")?;
                            if k < t.torches as i32 {
                                ws.put(Pos::new(p.x, prev.y + 2 * k + 1, p.z), TORCH)?;
                            }
                        }
                        // Exit dust on the cap (strongly powered: fresh 15).
                        ws.put(p, DUST)?;
                        ws.set_label(p, label);
                        since = 0;
                    }
                    ViaKind::GlassTower { rise } => {
                        // 2x1 alternating glass upward staircase (0 ticks!).
                        for k in 1..=rise {
                            let (gx, gz) = if k % 2 == 1 {
                                (prev.x + *dx, prev.z + *dz)
                            } else {
                                (prev.x, prev.z)
                            };
                            ws.put(Pos::new(gx, prev.y + k - 1, gz), "minecraft:glass")?;
                            let dp = Pos::new(gx, prev.y + k, gz);
                            ws.put(dp, DUST)?;
                            ws.set_label(dp, label);
                        }
                        since = since.saturating_add(rise as u32);
                    }
                }
                continue;
            }
            if ws.get(p).is_some_and(blocks::is_dust) {
                // Reused own-net trunk: treat as due for refresh.
                since = refresh;
                continue;
            }
            ws.support(p.offset(0, -1, 0), "route")?;
            since = since.saturating_add(1);
            let need_refresh = can_repeat[i]
                && (since >= refresh || since.saturating_add(dist_to_next[i]) > max_reach);
            if need_refresh {
                let pr = path[i - 1].pos;
                let facing = blocks::facing_name(pr.x - p.x, pr.z - p.z)
                    .expect("collinear step is axis-aligned");
                ws.put(p, &blocks::repeater(facing, 1))?;
                since = 0;
            } else {
                ws.put(p, DUST)?;
                ws.set_label(p, label);
            }
        }
        Ok(())
    }
}

/// Every physical voxel claimed when emitting `path` (dust, supports, and via
/// columns). Used by congestion negotiation to prevent support-on-dust and
/// via-column collisions between co-routed nets.
fn path_physical_footprint(path: &[PathStep<RMove>], vias: &ViaRegistry) -> Vec<Pos> {
    let mut out = Vec::with_capacity(path.len() * 2);
    for (i, step) in path.iter().enumerate() {
        let p = step.pos;
        if let Some(RMove::Climb { dx, dz, via }) = &step.tag {
            let prev = path[i - 1].pos;
            let t = vias.get(*via);
            match t.kind {
                ViaKind::TorchLadder => {
                    let entry = prev.offset(*dx, 0, *dz);
                    out.push(entry);
                    out.push(entry.offset(0, -1, 0));
                    for k in 0..=t.rise() {
                        out.push(Pos::new(p.x, prev.y + k, p.z));
                    }
                }
                ViaKind::GlassTower { rise } => {
                    for k in 1..=rise {
                        let (gx, gz) = if k % 2 == 1 {
                            (prev.x + *dx, prev.z + *dz)
                        } else {
                            (prev.x, prev.z)
                        };
                        out.push(Pos::new(gx, prev.y + k - 1, gz));
                        out.push(Pos::new(gx, prev.y + k, gz));
                    }
                }
            }
        } else {
            out.push(p);
            out.push(p.offset(0, -1, 0));
        }
    }
    out
}

/// All dust positions emitted by `path` (including ladder entry dust and glass
/// tower intermediate dust).
fn path_dust_cells(path: &[PathStep<RMove>], vias: &ViaRegistry) -> Vec<Pos> {
    let mut out = Vec::with_capacity(path.len());
    for (i, step) in path.iter().enumerate() {
        let p = step.pos;
        if let Some(RMove::Climb { dx, dz, via }) = &step.tag {
            let prev = path[i - 1].pos;
            let t = vias.get(*via);
            match t.kind {
                ViaKind::TorchLadder => {
                    out.push(prev.offset(*dx, 0, *dz));
                    out.push(p);
                }
                ViaKind::GlassTower { rise } => {
                    for k in 1..=rise {
                        let (gx, gz) = if k % 2 == 1 {
                            (prev.x + *dx, prev.z + *dz)
                        } else {
                            (prev.x, prev.z)
                        };
                        out.push(Pos::new(gx, prev.y + k, gz));
                    }
                }
            }
        } else {
            out.push(p);
        }
    }
    out
}

/// Inter-net conflict hook for negotiation:
/// 1. Electrical dust-to-dust adjacency (side or 1-y diagonal) between nets.
/// 2. Support-capping-diagonal-dust (a net's support at `y+1` directly above
///    another net's stair or glass-tower diagonal dust).
fn path_conflicts(paths: &BTreeMap<usize, Vec<PathStep<RMove>>>, vias: &ViaRegistry) -> Vec<Pos> {
    use std::hash::{BuildHasherDefault, Hasher};
    #[derive(Default)]
    struct PosFx(u64);
    impl Hasher for PosFx {
        #[inline]
        fn finish(&self) -> u64 {
            self.0
        }
        #[inline]
        fn write(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.0 = (self.0.rotate_left(5) ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
            }
        }
        #[inline]
        fn write_i32(&mut self, i: i32) {
            self.0 =
                (self.0.rotate_left(5) ^ (i as u32 as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    type FastPosSet = HashSet<Pos, BuildHasherDefault<PosFx>>;

    let mut out = Vec::new();
    let total_est: usize = paths.values().map(|p| p.len()).sum();
    let mut prev_dust: FastPosSet = FastPosSet::with_capacity_and_hasher(total_est, Default::default());
    let mut prev_diag_dust: FastPosSet = FastPosSet::default();
    let mut prev_supports: FastPosSet = FastPosSet::with_capacity_and_hasher(total_est, Default::default());

    for (idx, path) in paths.values().enumerate() {
        let dust = path_dust_cells(path, vias);
        let mut diag_dust = Vec::new();
        let mut supports = Vec::with_capacity(path.len());

        for (i, step) in path.iter().enumerate() {
            let p = step.pos;
            let is_diag = matches!(step.tag, Some(RMove::Up | RMove::Down))
                || path
                    .get(i + 1)
                    .is_some_and(|nx| matches!(nx.tag, Some(RMove::Up | RMove::Down)));
            if is_diag {
                diag_dust.push(p);
            }
            if let Some(RMove::Climb { dx, dz, via }) = &step.tag {
                let prev = path[i - 1].pos;
                let t = vias.get(*via);
                match t.kind {
                    ViaKind::TorchLadder => {
                        supports.push(prev.offset(*dx, -1, *dz));
                        for k in 0..=t.column_top() {
                            supports.push(Pos::new(p.x, prev.y + k, p.z));
                        }
                    }
                    ViaKind::GlassTower { rise } => {
                        diag_dust.push(prev);
                        for k in 1..=rise {
                            let (gx, gz) = if k % 2 == 1 {
                                (prev.x + *dx, prev.z + *dz)
                            } else {
                                (prev.x, prev.z)
                            };
                            diag_dust.push(Pos::new(gx, prev.y + k, gz));
                        }
                    }
                }
            } else {
                supports.push(p.offset(0, -1, 0));
            }
        }

        // Also detect intra-net self-collisions (where a single path loops over
        // itself so its own support or via block lands on one of its own dust
        // cells, which would trigger an Emit(Collision)).
        let mut own_dust: FastPosSet =
            FastPosSet::with_capacity_and_hasher(dust.len(), Default::default());
        own_dust.extend(dust.iter().copied());
        for &s in &supports {
            if own_dust.contains(&s) {
                out.push(s);
                out.push(s.offset(0, 1, 0));
            }
        }

        if idx > 0 {
            for &p in &dust {
                for (dx, dz) in H_MOVES {
                    for dy in -1..=1 {
                        let q = p.offset(dx, dy, dz);
                        if prev_dust.contains(&q) {
                            out.push(p);
                            out.push(q);
                        }
                    }
                }
            }
            for &s in &supports {
                let below = s.offset(0, -1, 0);
                if prev_diag_dust.contains(&below) {
                    out.push(s);
                    out.push(below);
                }
            }
            for &d in &diag_dust {
                let above = d.offset(0, 1, 0);
                if prev_supports.contains(&above) {
                    out.push(d);
                    out.push(above);
                }
            }
        }

        prev_dust.extend(dust);
        prev_diag_dust.extend(diag_dust);
        prev_supports.extend(supports);
    }
    out
}

/// Legacy pairwise dust-adjacency conflict helper (kept for unit testing).
#[cfg(test)]
fn electrical_conflicts(footprints: &BTreeMap<usize, Vec<Pos>>) -> Vec<Pos> {
    let mut previous = HashSet::new();
    let mut out = Vec::new();
    for (earlier, cells) in footprints.values().zip(footprints.values().skip(1)) {
        previous.extend(earlier.iter().copied());
        for &p in cells {
            for (dx, dz) in H_MOVES {
                for dy in -1..=1 {
                    let q = p.offset(dx, dy, dz);
                    if previous.contains(&q) {
                        out.extend([p, q]);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_conflicts_match_pairwise_contacts() {
        let p = Pos::new(0, 1, 0);
        let mut nets = BTreeMap::from([(2, vec![p, p.offset(1, 0, 0), p])]);
        assert!(electrical_conflicts(&nets).is_empty());
        nets.insert(5, vec![p, p.offset(0, 1, -1), p.offset(0, -1, 1)]);
        nets.insert(8, vec![p.offset(-1, 0, 0), p.offset(0, 0, 1)]);
        nets.insert(9, vec![p.offset(-1, 2, 0), p.offset(1, 0, 2)]);
        let mut expected = BTreeSet::new();
        for (i, a) in &nets {
            for (j, b) in &nets {
                if i < j {
                    for x in a {
                        for y in b {
                            if x.x.abs_diff(y.x) + x.z.abs_diff(y.z) == 1 && x.y.abs_diff(y.y) <= 1
                            {
                                expected.extend([*x, *y]);
                            }
                        }
                    }
                }
            }
        }
        let actual: BTreeSet<_> = electrical_conflicts(&nets).into_iter().collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn floating_glass_pin_routes_and_preserves_glass() {
        let mut ws = Workspace::new();
        ws.put(Pos::new(0, 4, 0), "minecraft:glass").unwrap();
        ws.put(Pos::new(8, 4, 0), "minecraft:glass").unwrap();
        let router = RedstoneRouter::new();
        let res = router
            .route(&mut ws, Pos::new(0, 5, 0), Pos::new(8, 5, 0), "g", &[])
            .expect("glass pin route should succeed");
        assert!(res.cells >= 9);
        assert_eq!(ws.get(Pos::new(0, 4, 0)), Some("minecraft:glass"));
        assert_eq!(ws.get(Pos::new(8, 4, 0)), Some("minecraft:glass"));
        assert_eq!(ws.get(Pos::new(0, 5, 0)), Some(DUST));
        assert_eq!(ws.get(Pos::new(8, 5, 0)), Some(DUST));
    }

    #[test]
    fn bottom_slab_dst_fails_instantly_with_diagnostic() {
        let mut ws = Workspace::new();
        ws.put(
            Pos::new(8, 4, 0),
            "minecraft:smooth_stone_slab[type=bottom,waterlogged=false]",
        )
        .unwrap();
        let router = RedstoneRouter::new();
        let err = router
            .route(&mut ws, Pos::new(0, 5, 0), Pos::new(8, 5, 0), "bad", &[])
            .expect_err("bottom slab cannot host dust");
        match err {
            RouteError::InvalidEndpoint { role, pos, reason, .. } => {
                assert_eq!(role, "dst");
                assert_eq!(pos, Pos::new(8, 5, 0));
                assert!(reason.contains("slab"), "reason={reason}");
            }
            other => panic!("expected InvalidEndpoint, got {other:?}"),
        }
    }
}
