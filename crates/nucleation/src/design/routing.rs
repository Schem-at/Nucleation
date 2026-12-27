use super::planner::{Planner, Realization, UNKNOWN_ARRIVAL};
use super::types::{
    add, cell_bounds, plan_width_map, same_type_family, scale, transform_pos, transform_state,
    BusAlign, BusCost, BusLayer, BusState, BusStyle, DesignPort, Gate, OccupancyIndex, Occupant,
    RunInfo, Segment, SegmentKind, WidthAdapt, WidthMap, P3,
};
use super::Design;
use crate::design_decay::tile_dust_debt;
use crate::io_contract::{NetClassRule, PortDirection};
use crate::routing::engine::blocks as rblocks;
use std::collections::{BTreeMap, BTreeSet};

impl Design {
    /// Declare AND realize a bus from `driver` to `sinks`, threading the
    /// optional `gates` in order. One driver, N sinks: sinks beyond the
    /// first branch off the trunk at dust junctions. Declaration errors
    /// (unknown port, width mismatch, invalid style, duplicate name) are
    /// `Err`; geometric unroutability is a returned [`BusState::Failed`] —
    /// realization is atomic and never leaves a half-routed fragment.
    pub fn route_bus(
        &mut self,
        name: impl Into<String>,
        driver: &str,
        sinks: &[&str],
        gates: Vec<Gate>,
        style: BusStyle,
    ) -> Result<BusState, String> {
        self.route_bus_inner(
            name.into(),
            &[driver],
            sinks,
            gates,
            style,
            false,
            WidthAdapt::default(),
        )
    }


    /// [`Design::route_bus`] with an explicit WIDTH-ADAPTATION policy.
    ///
    /// A width mismatch is a layout question, not an error. 3 BCD-hundreds bits
    /// fit inside a 4-bit `bcd` input; the only decision is which 3 of the 4
    /// they drive, and the destination bits nothing drives read 0 with no
    /// hardware at all (undriven dust IS logical 0 — verified in-sim by
    /// `tests/design_width_adapt.rs`).
    ///
    /// - [`BusAlign::Lsb`] (the default): bit 0 to bit 0, magnitude preserved.
    /// - [`BusAlign::Msb`]: top bit to top bit — a shift up by the width
    ///   difference, which is what fixed-point fields want.
    /// - [`BusAlign::Shift`]: place the word anywhere.
    /// - `truncate`: permit dropping source bits that fall outside. Refused by
    ///   default, because losing a word's high bits is not the router's call.
    ///
    /// Adaptation applies to a single driver and a single sink; a fanout or a
    /// wired-OR merge still requires one common width, so nobody has to reason
    /// about several different mappings sharing one trunk.
    pub fn route_bus_adapted(
        &mut self,
        name: impl Into<String>,
        driver: &str,
        sinks: &[&str],
        gates: Vec<Gate>,
        style: BusStyle,
        adapt: WidthAdapt,
    ) -> Result<BusState, String> {
        self.route_bus_inner(name.into(), &[driver], sinks, gates, style, false, adapt)
    }


    /// Declare AND realize a wired-OR bus: multiple drivers are legal ONLY
    /// through this explicit merge (`merge="or"`). Extra drivers join the
    /// trunk as dust-merge branches (diode-isolated); the LVS intent stays
    /// ONE net per bit.
    pub fn route_bus_or(
        &mut self,
        name: impl Into<String>,
        drivers: &[&str],
        sinks: &[&str],
        gates: Vec<Gate>,
        style: BusStyle,
    ) -> Result<BusState, String> {
        self.route_bus_inner(
            name.into(),
            drivers,
            sinks,
            gates,
            style,
            true,
            WidthAdapt::default(),
        )
    }


    #[allow(clippy::too_many_arguments)]
    pub(super) fn route_bus_inner(
        &mut self,
        name: String,
        drivers: &[&str],
        sinks: &[&str],
        gates: Vec<Gate>,
        style: BusStyle,
        merge_or: bool,
        adapt: WidthAdapt,
    ) -> Result<BusState, String> {
        if self.buses.contains_key(&name) {
            return Err(format!("bus `{name}` already exists"));
        }
        style.validate()?;
        if drivers.is_empty() {
            return Err(format!("bus `{name}` needs at least one driver"));
        }
        if drivers.len() > 1 && !merge_or {
            return Err(format!(
                "bus `{name}`: {} drivers are only legal as an explicit wired-OR merge \
                 (route_bus_or / merge=\"or\")",
                drivers.len()
            ));
        }
        // Promote executor-only endpoints before resolving them, so routing to
        // a community cell's lever input just works. Nothing else about the
        // route changes: a promoted port resolves like any other dust port.
        // Ordered and deduplicated so the promotions recorded on the bus are
        // deterministic regardless of how the endpoints were listed.
        let mut promotions: Vec<String> = Vec::new();
        if self.auto_promote {
            let mut seen: BTreeSet<String> = BTreeSet::new();
            for ep in drivers.iter().chain(sinks.iter()) {
                if !seen.insert(ep.to_string()) {
                    continue;
                }
                if let Some(note) = self.auto_promote_endpoint(ep) {
                    promotions.push(note);
                }
            }
        }

        let mut driver_ports: Vec<DesignPort> = Vec::new();
        for dn in drivers {
            let drv = self
                .resolve_port(dn)
                .map_err(|e| format!("bus `{name}`: driver {e}"))?;
            if drv.direction == PortDirection::Output {
                return Err(format!(
                    "bus `{name}`: `{dn}` receives signal, it cannot drive — swap the endpoints \
                     (a design output, or a cell's input port, is a sink)"
                ));
            }
            if let Some(first) = driver_ports.first() {
                if drv.width != first.width {
                    return Err(format!(
                        "bus `{name}`: driver `{dn}` width {} != driver `{}` width {}",
                        drv.width, first.name, first.width
                    ));
                }
            }
            driver_ports.push(drv);
        }
        if sinks.is_empty() {
            return Err(format!("bus `{name}` needs at least one sink"));
        }
        let mut sink_ports = Vec::new();
        let mut width_map: Option<WidthMap> = None;
        for s in sinks {
            let sp = self
                .resolve_port(s)
                .map_err(|e| format!("bus `{name}`: sink {e}"))?;
            if sp.direction == PortDirection::Input {
                return Err(format!(
                    "bus `{name}`: `{s}` drives signal, it cannot be a sink — swap the endpoints \
                     (a design input, or a cell's output port, is a driver)"
                ));
            }
            // Adapt when the widths differ, and ALSO when the caller asked for
            // a specific placement: `shift(2)` between two 8-bit ports is a real
            // request, and ignoring it because the widths happen to match would
            // be the worst kind of surprise.
            let asked = !matches!(adapt.align, BusAlign::Lsb) || adapt.truncate;
            if sp.width != driver_ports[0].width || asked {
                // A width mismatch is a LAYOUT question, and the router answers
                // it — but only where one answer is unambiguous. Several sinks
                // sharing a trunk would each want their own mapping, so those
                // still need one common width.
                if sp.width != driver_ports[0].width && (sinks.len() > 1 || drivers.len() > 1) {
                    return Err(format!(
                        "bus `{name}`: sink `{s}` width {} != driver width {} — width adaptation \
                         applies to a single driver and a single sink, so a fanout or wired-OR \
                         merge needs one common width (route the odd sink as its own bus)",
                        sp.width, driver_ports[0].width
                    ));
                }
                let m = plan_width_map(driver_ports[0].width, sp.width, adapt)
                    .map_err(|e| format!("bus `{name}`: {e}"))?;
                // Equal widths, no shift, nothing dropped: nothing to say, so
                // leave the bus unadorned.
                if !m.is_identity() {
                    width_map = Some(m);
                }
            }
            // Two integer words of DIFFERENT widths are different `IoType`s by
            // construction, so the type check has to look past the width once
            // an adaptation has resolved it; everything else still has to match.
            if sp.ty != driver_ports[0].ty
                && !(width_map.is_some() && same_type_family(&driver_ports[0].ty, &sp.ty))
            {
                return Err(format!(
                    "bus `{name}`: sink `{s}` type {:?} != driver `{}` type {:?}",
                    sp.ty, driver_ports[0].name, driver_ports[0].ty
                ));
            }
            sink_ports.push(sp);
        }

        let mut layer = BusLayer {
            name: name.clone(),
            driver: drivers[0].to_string(),
            extra_drivers: drivers[1..].iter().map(|s| s.to_string()).collect(),
            merge_or,
            sinks: sinks.iter().map(|s| s.to_string()).collect(),
            gates,
            style,
            state: BusState::Intended,
            fragment: BTreeMap::new(),
            runs: Vec::new(),
            segments: Vec::new(),
            gate_cells: BTreeMap::new(),
            rule: None,
            promotions,
            width_map,
            cost: BusCost::default(),
        };

        match self.realize(
            Some(&name),
            &driver_ports,
            &sink_ports,
            &layer.gates,
            &layer.style,
            layer.width_map.as_ref(),
        ) {
            Ok(real) => {
                Self::fill_layer(&mut layer, real.fragment, real.segments, real.gate_cells);
                self.apply_amendments(real.amendments);
            }
            Err(reason) => {
                layer.state = BusState::Failed(reason);
            }
        }
        let state = layer.state.clone();
        self.touch_bus(&name);
        self.buses.insert(name.clone(), layer);
        // A ROUTE IS NOT A SUCCESS UNTIL IT CONDUCTS. Placement succeeding says
        // only that the cells fit; it says nothing about the signal arriving.
        let state = if matches!(state, BusState::Routed) {
            self.accept_if_conducting(&name)
        } else {
            state
        };
        // FIRST-COME-FIRST-SERVED IS THE BUG. A bus declared later competes for
        // space that earlier buses already took, and the loser is whoever asked
        // last — not whoever had the worse alternative. Before accepting the
        // failure, rip the buses that are in the way and let this one go first.
        // This runs for an electrical failure too: a lane shorted against a
        // neighbour is exactly the kind of thing reordering can cure.
        //
        // Least invasive repair first: STAGE the bus's own detour (touches
        // nobody), then reorder against the neighbours. Multi-net negotiation
        // is deliberately not an automatic third rung: the measured five-bus
        // residue is a two-page odd cycle, so it cannot route without adding a
        // real crossing or another level, while PathFinder adds minutes to this
        // interactive failure path.
        let state = if matches!(state, BusState::Failed(_)) {
            match self.self_stage(&name) {
                BusState::Routed => BusState::Routed,
                _ => self.rip_up_and_retry(&name),
            }
        } else {
            state
        };
        Ok(state)
    }


    /// Buses currently Routed whose geometry sits in the workspace `name` needs.
    ///
    /// The region is the bounding box of `name`'s own endpoints and gates, grown
    /// by the corridor search's first-rung margin — the area a detour for this
    /// bus could plausibly want. Deliberately geometric rather than parsed out
    /// of the failure reason: the reason is a user-facing sentence and must stay
    /// free to change wording.
    pub(super) fn contesting_buses(&self, name: &str) -> BTreeSet<String> {
        let Some(layer) = self.buses.get(name) else {
            return BTreeSet::new();
        };
        let mut pts: Vec<P3> = Vec::new();
        for ep in layer.driver_names().iter().chain(layer.sinks.iter()) {
            if let Ok(p) = self.resolve_port(ep) {
                // Both ends of the stack: an 8-bit port spans 16 levels, and a
                // box around bit 0 alone would miss what blocks bit 7.
                pts.push(p.anchor);
                pts.push(p.wire(p.width.saturating_sub(1)));
            }
        }
        for g in &layer.gates {
            pts.push(g.anchor);
        }
        if pts.is_empty() {
            return BTreeSet::new();
        }
        let m = crate::design_corridor::LADDER[0].margin;
        let lo = (
            pts.iter().map(|p| p.0).min().unwrap() - m,
            pts.iter().map(|p| p.1).min().unwrap() - m,
            pts.iter().map(|p| p.2).min().unwrap() - m,
        );
        let hi = (
            pts.iter().map(|p| p.0).max().unwrap() + m,
            pts.iter().map(|p| p.1).max().unwrap() + m,
            pts.iter().map(|p| p.2).max().unwrap() + m,
        );
        let inside = |p: &P3| {
            (lo.0..=hi.0).contains(&p.0)
                && (lo.1..=hi.1).contains(&p.1)
                && (lo.2..=hi.2).contains(&p.2)
        };
        self.buses
            .values()
            .filter(|b| b.name != name && matches!(b.state, BusState::Routed))
            .filter(|b| b.fragment.keys().any(inside))
            .map(|b| b.name.clone())
            .collect()
    }


    /// How many buses are Routed right now — the quantity rip-up-and-retry is
    /// allowed to improve and forbidden to trade away.
    pub(super) fn routed_count(&self) -> usize {
        self.buses
            .values()
            .filter(|b| matches!(b.state, BusState::Routed))
            .count()
    }


    /// SELF-STAGING: retry a failed bus with a waypoint the router derives
    /// itself, instead of printing one and asking the user for it.
    ///
    /// The adversarial audit's cheapest finding: a `t5_03` refusal routes
    /// successfully with ONE caller-supplied waypoint, and the router's own
    /// failure text already names the clear level it should go to — so the
    /// information needed to succeed is in hand at the moment of failure and was
    /// being thrown away. Across the sweep 23 problems are beaten by a
    /// caller-supplied `gate*` variant, on a knob that has always been public
    /// API. The router can try it itself.
    ///
    /// Candidates, cheapest first:
    /// 1. a waypoint on the straight line between the endpoints, at the bus's
    ///    OWN level — this stages a long span into two shorter problems, which
    ///    is what `gate_early_src` / `gate_late_src` do by hand;
    /// 2. the same fractions on each level [`crate::design_corridor::clear_levels`]
    ///    reports clear, nearest level first — this stages a level change to a
    ///    lane that is known to exist.
    ///
    /// The gate is recorded on the bus under an `auto` name, so a staged route
    /// is inspectable and rips with the bus like any other. Tried BEFORE
    /// rip-up-and-retry: staging disturbs nobody, while ripping rearranges the
    /// neighbours, and the least invasive repair that works is the right one.
    pub(super) fn self_stage(&mut self, name: &str) -> BusState {
        let Some(layer) = self.buses.get(name) else {
            return BusState::Intended;
        };
        // Only single-driver / single-sink, ungated buses: a bus that already
        // carries waypoints was staged by its author, and second-guessing a
        // fanout's junction geometry is a different problem.
        if !layer.gates.is_empty() || layer.sinks.len() != 1 || !layer.extra_drivers.is_empty() {
            return layer.state.clone();
        }
        let (Ok(drv), Ok(snk)) = (
            self.resolve_port(&layer.driver),
            self.resolve_port(&layer.sinks[0]),
        ) else {
            return layer.state.clone();
        };
        let (a, b) = (drv.anchor, snk.anchor);
        let step = drv.step;
        let width = drv.width;
        let failed = layer.state.clone();

        let lerp = |num: i32, den: i32, y: i32| -> P3 {
            (
                a.0 + (b.0 - a.0) * num / den,
                y,
                a.2 + (b.2 - a.2) * num / den,
            )
        };
        let mut levels = vec![a.1];
        if a.1 == b.1 {
            let occ = self.occupancy_index();
            levels.extend(crate::design_corridor::clear_levels(&occ, a, b, width));
        }
        let mut candidates: Vec<P3> = Vec::new();
        for y in levels {
            for (num, den) in [(1, 2), (1, 4), (3, 4)] {
                let c = lerp(num, den, y);
                if c != a && c != b && !candidates.contains(&c) {
                    candidates.push(c);
                }
            }
        }

        for anchor in candidates {
            let before = self.buses[name].gates.clone();
            self.buses.get_mut(name).unwrap().gates = vec![Gate {
                name: "auto0".to_string(),
                anchor,
                step,
            }];
            if let BusState::Routed = self.reroute_one(name) {
                return BusState::Routed;
            }
            self.buses.get_mut(name).unwrap().gates = before;
        }
        // Nothing staged: leave the bus exactly as it failed, with its original
        // reason rather than the last candidate's.
        self.set_failed(
            name,
            match &failed {
                BusState::Failed(r) => r.clone(),
                _ => "unroutable".to_string(),
            },
        )
    }


    /// RIP-UP-AND-RETRY for a bus that could not be routed: rip the buses in its
    /// way, route IT first, then put them back.
    ///
    /// Measured on `tests/design_routability.rs`: the residual failures are not
    /// occupancy and not search budget (a 1.5M-node rung recovered zero of
    /// them). They are ORDERING — `skip4` fails because `skip0`, routed four
    /// declarations earlier, took the one lane crossing the span `skip4` needs.
    /// Nothing a single-net search can see will fix that; only reconsidering the
    /// earlier bus will.
    ///
    /// STRICTLY IMPROVING, and that is the whole safety argument. The retry is
    /// attempted on a snapshot and kept only if it raises the routed count. A
    /// swap that routes this bus by failing another is a lateral move that
    /// churns geometry for nothing, so it is discarded and the original failure
    /// stands. Nothing that routed before can end up unrouted.
    ///
    /// DETERMINISTIC: the rip set is a `BTreeSet`, so the retry order is name
    /// order; [`Design::co_reroute`] then runs its own bounded rounds in the
    /// same order. No randomness, seeded or otherwise, anywhere in the loop.
    ///
    /// Cost: one `Design` clone on the failure path only. A bus that routes
    /// never pays it.
    pub(super) fn rip_up_and_retry(&mut self, name: &str) -> BusState {
        let failed_state = self.bus_state(name).cloned().unwrap_or(BusState::Intended);
        let contesting = self.contesting_buses(name);
        if contesting.is_empty() {
            return failed_state;
        }
        let before = self.routed_count();
        let snapshot = self.clone();
        for b in &contesting {
            let _ = self.rip(b);
        }
        // The failing bus goes FIRST. Reversing the order is the entire
        // mechanism; everything else here is bookkeeping and safety.
        let state = self.reroute_one(name);
        let rev0 = self.layer_revision();
        let _ = self.co_reroute(contesting, rev0);
        if self.routed_count() > before {
            state
        } else {
            *self = snapshot;
            failed_state
        }
    }


    /// Attach a net-class discipline to a bus; [`Design::check`] enforces
    /// its `max_len_rt` delay budget and `y_band` layer assignment.
    pub fn set_bus_rule(&mut self, bus: &str, rule: NetClassRule) -> Result<(), String> {
        self.buses
            .get_mut(bus)
            .ok_or_else(|| format!("unknown bus `{bus}`"))?
            .rule = Some(rule);
        Ok(())
    }


    /// Edit the loose block layer: plain `set_block` on the base
    /// schematic. The cell participates in occupancy and flatten like any
    /// other loose hardware.
    pub fn set_block(&mut self, p: P3, block: &str) -> Result<(), String> {
        self.base
            .set_block_from_string(p.0, p.1, p.2, block)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }


    pub(super) fn fill_layer(
        layer: &mut BusLayer,
        fragment: BTreeMap<P3, String>,
        segments: Vec<Segment>,
        gate_cells: BTreeMap<String, BTreeSet<P3>>,
    ) {
        layer.fragment = fragment;
        layer.runs = segments.iter().flat_map(|s| s.runs.clone()).collect();
        layer.segments = segments;
        layer.gate_cells = gate_cells;
        layer.state = BusState::Routed;
    }


    /// Apply crossing amendments to the buses they target, keeping their
    /// fragments AND per-segment cell sets consistent.
    /// An amendment rewrites a bus that was never ripped and is named in NO
    /// report, so it is stamped as changed here — otherwise the studio, which
    /// redraws only what the engine reports, leaves the crossed bus showing
    /// its pre-station geometry.
    pub(super) fn apply_amendments(&mut self, amendments: Vec<(String, Vec<P3>, BTreeMap<P3, String>)>) {
        let mut touched: Vec<String> = Vec::new();
        for (bus, removals, additions) in amendments {
            self.touch_bus(&bus);
            let target = self.buses.get_mut(&bus).expect("amended bus exists");
            // The segment losing cells also receives the station cells.
            let seg_idx = removals
                .iter()
                .find_map(|p| target.segments.iter().position(|s| s.cells.contains(p)));
            for p in &removals {
                target.fragment.remove(p);
                for seg in target.segments.iter_mut() {
                    seg.cells.remove(p);
                }
            }
            if let Some(i) = seg_idx {
                target.segments[i].cells.extend(additions.keys().copied());
            }
            target.fragment.extend(additions);
            touched.push(bus);
        }
        // An amendment REMOVES dust from the bus it stations, and a removal
        // changes the connection state of every wire that pointed at it. Draw
        // the amended bus again rather than leaving dots around the station.
        if !touched.is_empty() {
            let occ = self.occupancy_index();
            for bus in touched {
                if let Some(target) = self.buses.get_mut(&bus) {
                    let mut frag = std::mem::take(&mut target.fragment);
                    Self::rewire_fragment(&mut frag, &occ);
                    self.buses.get_mut(&bus).unwrap().fragment = frag;
                }
            }
        }
    }


    /// The design-wide spatial occupancy index: loose blocks, instance
    /// footprints, routed bus fragments, and instance influence halos.
    pub fn occupancy_index(&self) -> OccupancyIndex {
        self.occupancy_for_plan(&BTreeSet::new(), &BTreeSet::new())
    }


    /// The instances whose influence halo a bus with these endpoints may
    /// enter: the ones that own an endpoint. Routing *into* the cell you are
    /// connecting to is legal — that is what a pin is for — while the
    /// instance's hard body cells still protect themselves, and every other
    /// instance's halo still blocks.
    pub(super) fn halo_exempt(&self, endpoints: &[String]) -> BTreeSet<String> {
        endpoints
            .iter()
            .filter_map(|p| p.split_once('.').map(|(i, _)| i.to_string()))
            .filter(|i| self.instances.iter().any(|inst| &inst.name == i))
            .collect()
    }


    /// The occupancy index minus `skip` (cells a partial rip vacated), with
    /// the halos of `halo_exempt` instances suppressed (pin access).
    pub(super) fn occupancy_for_plan(
        &self,
        skip: &BTreeSet<P3>,
        halo_exempt: &BTreeSet<String>,
    ) -> OccupancyIndex {
        let mut idx = OccupancyIndex::default();
        for (bp, bs) in self.base.iter_blocks() {
            let s = bs.to_string();
            if crate::universal_schematic::is_air(bs.get_name()) {
                continue;
            }
            let p = (bp.x, bp.y, bp.z);
            if skip.contains(&p) {
                continue;
            }
            idx.cells.insert(p, (s, Occupant::Loose));
        }
        for inst in &self.instances {
            let cell = &self.cells[&inst.cell];
            let bbox = cell_bounds(&cell.schematic);
            for (bp, bs) in self.instance_local_blocks(inst) {
                let s = transform_state(&bs, inst.rot_y).to_string();
                if crate::universal_schematic::is_air(bs.get_name()) {
                    continue;
                }
                let p = transform_pos(bp, bbox.min, bbox.max, inst.rot_y, inst.at);
                if skip.contains(&p) {
                    continue;
                }
                idx.cells
                    .insert(p, (s, Occupant::Instance(inst.name.clone())));
            }
        }
        for bus in self.buses.values() {
            for (p, b) in &bus.fragment {
                if skip.contains(p) {
                    continue;
                }
                idx.cells
                    .insert(*p, (b.clone(), Occupant::Bus(bus.name.clone())));
            }
        }
        // Influence halos never shadow hard cells.
        for inst in &self.instances {
            if halo_exempt.contains(&inst.name) {
                continue;
            }
            let cell = &self.cells[&inst.cell];
            let bbox = cell_bounds(&cell.schematic);
            let map = |p: P3| transform_pos(p, bbox.min, bbox.max, inst.rot_y, inst.at);
            // A declared keepout is designer INTENT and stays absolute; the
            // default dilation is only a proxy for electrical interference,
            // which the transport model now decides exactly.
            let soft = cell.contract.physical.keepouts.is_empty();
            for (min, max) in Self::halo_boxes(cell, bbox.min, bbox.max) {
                let a = map(min);
                let b = map(max);
                let lo = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
                let hi = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
                for x in lo.0..=hi.0 {
                    for y in lo.1..=hi.1 {
                        for z in lo.2..=hi.2 {
                            let p = (x, y, z);
                            if idx.cells.contains_key(&p) || skip.contains(&p) {
                                continue;
                            }
                            idx.halos.insert(p, inst.name.clone());
                            if soft {
                                idx.soft_halos.insert(p);
                            }
                        }
                    }
                }
            }
        }
        idx.port_lanes = self.vertical_port_lanes();
        idx
    }


    /// Every VERTICAL-STACK port in the design — declared design ports and
    /// derived instance ports alike — as `(bit-0 cell, step, width)`, for
    /// [`OccupancyIndex::port_lanes`].
    ///
    /// Ports whose bits advance horizontally are omitted on purpose: the
    /// corridor search's unit is a column of the 2y-pitch stack, so it can
    /// reason about "the lane this port leaves along" only when the port IS
    /// such a stack. A row port's bits each need their own escape and that is a
    /// different geometry.
    ///
    /// A port whose bus is already routed needs no protection — its lane is
    /// occupied by that bus, so the freeness test in
    /// [`crate::design_corridor::BusFabric::column_reserved`] finds nothing to
    /// reserve. The list is therefore safe to compute unconditionally.
    pub(super) fn vertical_port_lanes(&self) -> Vec<(P3, P3, u8)> {
        let vertical = |step: P3| step.0 == 0 && step.2 == 0 && step.1 != 0;
        let mut out: Vec<(P3, P3, u8)> = self
            .ports
            .values()
            .filter(|p| vertical(p.step))
            .map(|p| (p.anchor, p.step, p.width))
            .collect();
        // Instance ports are DERIVED from the contract, so a contract error
        // must not take the occupancy index down with it: an escape lane is an
        // optimisation, and the caller that really needs the port will report
        // the error itself through `resolve_port`.
        if let Ok(ports) = self.instance_ports() {
            for p in ports {
                if !p.routable() {
                    continue;
                }
                let (Some(wires), Some(step)) = (p.wires.as_ref(), p.step) else {
                    continue;
                };
                if let (Some(anchor), true) = (wires.first(), vertical(step)) {
                    out.push((*anchor, step, p.width));
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }


    /// Realize a bus (pure planning: no mutation). `Err` is the
    /// user-facing failure reason. `exclude` names the bus being planned
    /// so its own surviving runs are not treated as crossings.
    ///
    /// Realization shape: a TRUNK (primary driver -> gates -> primary
    /// sink; straight runs, or one implicit L corner per waypoint pair)
    /// plus a BRANCH per extra sink (fanout) and per extra driver
    /// (wired-OR), each joining the trunk at a plain-dust junction,
    /// diode-isolated by a repeater on the branch side.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn realize(
        &self,
        exclude: Option<&str>,
        drivers: &[DesignPort],
        sinks: &[DesignPort],
        gates: &[Gate],
        style: &BusStyle,
        width_map: Option<&WidthMap>,
    ) -> Result<Realization, String> {
        let step = (0, 2, 0);
        // WIDTH ADAPTATION is pure geometry once the mapping is resolved: route
        // the OVERLAPPING bits only, and slide each end's bit-0 anchor to the
        // first bit it actually carries. The stack pitch is unchanged, so every
        // template, crossing rule and DRC downstream sees an ordinary bus that
        // happens to be narrower. Sink bits nothing drives are simply not built
        // — undriven dust is logical 0, so tying them costs no hardware.
        let width = width_map.map_or(drivers[0].width, |m| m.bits);
        let (drivers, sinks) = match width_map {
            None => (drivers.to_vec(), sinks.to_vec()),
            Some(m) => {
                let slide = |p: &DesignPort, bit: i32| -> DesignPort {
                    let mut q = p.clone();
                    q.anchor = add(q.anchor, scale(q.step, bit));
                    q.width = m.bits;
                    q
                };
                (
                    vec![slide(&drivers[0], m.from_bit as i32)],
                    vec![slide(&sinks[0], m.from_bit as i32 + m.shift)],
                )
            }
        };
        let (drivers, sinks) = (&drivers[..], &sinks[..]);
        let x_row = |s: P3| s.0 != 0 && s.1 == 0 && s.2 == 0;
        let z_row = |s: P3| s.0 == 0 && s.1 == 0 && s.2 != 0;
        let balanced_flat_turn = drivers.len() == 1
            && sinks.len() == 1
            && ((x_row(drivers[0].step) && z_row(sinks[0].step))
                || (z_row(drivers[0].step) && x_row(sinks[0].step)));
        for p in drivers.iter().chain(sinks.iter()) {
            if p.step != step && p.step.1 != 0 {
                return Err(format!(
                    "unsupported bus form: this design realizes the verified vertical 2y-pitch \
                     stack (step (0,2,0)), and can adapt a HORIZONTAL row onto it; port `{}` has \
                     step {:?}, which is neither",
                    p.name, p.step
                ));
            }
        }
        for g in gates {
            if g.step != step {
                return Err(format!(
                    "gate `{}`: step {:?} does not match the bus form (0,2,0)",
                    g.name, g.step
                ));
            }
        }

        // Pin access: this bus may enter the halo of the instances it
        // terminates on.
        let endpoints: Vec<String> = drivers
            .iter()
            .chain(sinks.iter())
            .map(|p| p.name.clone())
            .collect();
        let mut occ = self.occupancy_for_plan(&BTreeSet::new(), &self.halo_exempt(&endpoints));

        // CONGRUENT PORTS NEED NO FORM AT ALL.
        //
        // The realizer is FORM-FIRST: it converts every port to the canonical
        // 2y stack, transports one dense bundle, and converts back. When both
        // ports already share a geometry that is not the canonical stack, that
        // pipeline builds TWO adapters — a gather bar and 8 climbing lanes at
        // each end — to reach a form it then immediately leaves. The bus is
        // really just N PARALLEL WIRES: bit k to bit k, no gather, no stack, no
        // fan. Detect that and route it that way.
        //
        // Deliberately NOT taken for the canonical stack: there the dense form
        // shares supports and separators between bits, so one 8-bit run beats
        // eight 1-bit lanes. This path exists to avoid conversions that buy
        // nothing, not to replace the form that pays for itself.
        if gates.is_empty() && drivers.len() == 1 && sinks.len() == 1 {
            if let Some(lanes) = Self::congruent_lanes(&drivers[0], &sinks[0], step) {
                let mut planner = Planner::new(self, exclude, style, &occ);
                let mut ok = true;
                for (k, (a, b)) in lanes.iter().enumerate() {
                    planner.begin_segment(SegmentKind::Trunk(k), *a, *b);
                    // Each lane is its own 1-bit run, so it gets its own
                    // refreshes and the ladder's full retry vocabulary; the
                    // ports being congruent is what keeps them parallel and
                    // skew-matched without an explicit bundle constraint.
                    if let Err(e) = planner.plan_pair(*a, *b, 1, &BTreeSet::new(), 0) {
                        ok = false;
                        let _ = e;
                        break;
                    }
                    planner.end_segment();
                }
                if ok {
                    let mut real = planner.finish();
                    if !real.fragment.is_empty() {
                        Self::rewire_fragment(&mut real.fragment, &occ);
                        for (_, _, additions) in real.amendments.iter_mut() {
                            Self::rewire_fragment(additions, &occ);
                        }
                        return Ok(real);
                    }
                }
                // Falling through to the form pipeline is always legal: the
                // parallel form is an OPTIMISATION, never the only answer.
            }
        }

        // FORM ADAPTATION IS THE BUS'S JOB. A port whose native geometry is a
        // horizontal row gets a row->stack adapter planned into THIS BUS's
        // fragment, so it is created and ripped with the bus and the component
        // is never edited beyond its own minimal in-place promotion.
        let mut adapters: Vec<(String, P3, crate::design_promote::PivotPlan)> = Vec::new();
        let mut anchor_of: BTreeMap<String, P3> = BTreeMap::new();
        for p in drivers.iter().chain(sinks.iter()) {
            if p.step == step {
                continue;
            }
            // The other end of the bus is what this adapter has to reach.
            let partner = if std::ptr::eq(p, &drivers[0]) {
                sinks.first().map(|q| q.anchor)
            } else {
                drivers.first().map(|q| q.anchor)
            };
            // A flat 90-degree turn uses two row-to-stack adapters. Gathering
            // both rows toward the same numbered bit makes their per-bit
            // gather distances ADD, so the early bits ride the shared trunk
            // and loop back while the late bits take a short path. Opposite
            // gather ends make those distances cancel: 2*i + 2*(n-1-i) is
            // constant. Coordinate the pair here; choosing each adapter in
            // isolation cannot see that end-to-end invariant.
            let gather_end = balanced_flat_turn.then(|| !std::ptr::eq(p, &drivers[0]));
            let plan = self.plan_form_adapter(p, &occ, partner, gather_end)?;
            anchor_of.insert(p.name.clone(), plan.column[0]);
            adapters.push((p.name.clone(), p.anchor, plan));
        }
        // The adapter's cells are the bus's own: other legs must route AROUND
        // them (so add them to the occupancy the planner sees) while the
        // planner is still allowed to write them (so mark them vacated).
        let mut adapter_cells: BTreeSet<P3> = BTreeSet::new();
        for (name, _, plan) in &adapters {
            for (q, blk) in &plan.cells {
                adapter_cells.insert(*q);
                occ.cells.insert(
                    *q,
                    (
                        blk.clone(),
                        Occupant::Bus(exclude.unwrap_or(name).to_string()),
                    ),
                );
            }
        }
        let occ = occ;

        // WHAT THE ADAPTERS ALREADY SPENT, measured off their stamped cells.
        //
        // A form adapter's gather column is not a fresh 15: the deepest bit's
        // gather leg can be seven dust cells past its last diode, so a run
        // LEAVING that column starts seven cells down, and a run ARRIVING at
        // one must leave seven cells in hand for it. Neither was accounted
        // anywhere; the old blanket `REFRESH_AT = 7` reserved exactly this
        // much slack by halving dust's reach for every run in the design,
        // which is why widening it broke the form conversions and nothing
        // else. Measuring it instead pays for it only where it is owed.
        //
        // Read off the geometry, not re-derived from `design_promote`'s pitch
        // arithmetic: a plan is the truth about what was stamped, and the two
        // cannot drift apart.
        let adapter_debt: BTreeMap<String, u32> = adapters
            .iter()
            .map(|(name, _, plan)| {
                // The station pattern is identical for every bit (matched skew),
                // so the binding constraint is the WORST bit's debt.
                let debt = plan
                    .column
                    .iter()
                    .map(|&c| {
                        tile_dust_debt(c, |q| {
                            plan.cells.get(&q).is_some_and(|b| rblocks::is_dust(b))
                        })
                    })
                    .max()
                    .unwrap_or(0);
                (name.clone(), debt)
            })
            .collect();

        // Downstream everything — waypoints, branch geometry, the planner —
        // works from the ADAPTED port: its anchor is the adapter's column head
        // and its form is the canonical stack. Nothing else needs to know.
        let adapt = |p: &DesignPort| -> DesignPort {
            let mut q = p.clone();
            if let Some(a) = anchor_of.get(&p.name) {
                q.anchor = *a;
                q.step = step;
            }
            q
        };
        let drivers: Vec<DesignPort> = drivers.iter().map(adapt).collect();
        let sinks: Vec<DesignPort> = sinks.iter().map(adapt).collect();
        let (drivers, sinks) = (&drivers[..], &sinks[..]);

        // Trunk waypoint chain: primary driver, gates, primary sink.
        let mut waypoints = vec![drivers[0].anchor];
        waypoints.extend(gates.iter().map(|g| g.anchor));
        waypoints.push(sinks[0].anchor);
        // A pair whose anchors sit on different levels is NOT a failure: the
        // planner inserts the verified level-shift tile (`shift_plan`) and the
        // bus changes level in form. Only a pair with too little run for the
        // tile fails, and it says so with the numbers.

        // Branch junctions must sit on the trunk the planner ACTUALLY lays,
        // and a trunk pair may now detour around an obstacle instead of
        // taking the x-first template. So when there are branches, plan the
        // trunk once as a probe to learn its real runs, then plan for real
        // with the junctions kept as plain dust. Without branches the probe
        // is pure waste, so skip it.
        let has_branches = sinks.len() > 1 || drivers.len() > 1;
        let trunk_runs = if has_branches {
            Self::probe_trunk_runs(self, exclude, style, &occ, &waypoints, width)?
        } else {
            Vec::new()
        };
        let mut branches: Vec<(String, RunInfo, P3, bool, P3)> = Vec::new();
        let mut keep: BTreeSet<P3> = BTreeSet::new();
        for sp in &sinks[1..] {
            let (run, junction) = Self::branch_geometry(&trunk_runs, sp, false)?;
            keep.insert(junction);
            branches.push((sp.name.clone(), run, junction, false, sp.anchor));
        }
        for dp in &drivers[1..] {
            let (run, junction) = Self::branch_geometry(&trunk_runs, dp, true)?;
            keep.insert(junction);
            branches.push((dp.name.clone(), run, junction, true, dp.anchor));
        }

        let mut planner = Planner::new(self, exclude, style, &occ);
        // Every SINK's adapter debt becomes an exit reserve at its anchor, so a
        // run that ends there stops spending in time for the adapter to finish
        // the job. Sink branches are covered too: they end at their own anchor.
        for sp in sinks.iter() {
            if let Some(&debt) = adapter_debt.get(&sp.name) {
                planner.reserves.insert(sp.anchor, debt);
            }
        }
        // Stamp the form adapters FIRST: they are this bus's cells, so the
        // planner must be allowed to write them even though they are in `occ`
        // (which is what makes the other legs route around them).
        planner.vacated.extend(adapter_cells.iter().copied());
        for (port, row_anchor, plan) in &adapters {
            planner.begin_segment(
                SegmentKind::Adapter(port.clone()),
                *row_anchor,
                plan.column[0],
            );
            for (q, blk) in &plan.cells {
                planner
                    .put(*q, blk)
                    .map_err(|e| format!("form adapter for `{port}`: {e}"))?;
            }
            planner.end_segment();
        }
        // The trunk leaves the primary driver's adapter already in debt — and if
        // the driver is an INSTANCE port, with an unknown debt on top of that.
        //
        // A cell OUTPUT port is a dust tap on the cell's own wire, and how far
        // that wire has already run inside the cell lives in the cell's
        // schematic, which the router never reads. The arrival is therefore
        // opaque and the conservative value is the only honest one — the exact
        // fallback the adversarial report prescribes for geometry whose budget is
        // not modelled, and what `plan_port_patch` already does for a mid-bus
        // splice. A SINK instance port needs nothing: `design_promote::plan_input`
        // puts a repeater into the attachment block, so that boundary refreshes.
        //
        // This is the whole of the BCD-chain regression. Every endpoint in the
        // adversarial corpus is loose lever/lamp hardware the router adapts
        // itself, so 103 problems never exercised an opaque arrival and the
        // chained adder -> BCD pipeline went 8/8 -> 1/8 while they stayed green.
        // It costs zero repeaters on that corpus (1956 either way) and restores
        // `bcd_arith`/`bcd_sevenseg` to 8/8.
        let mut since = adapter_debt.get(&drivers[0].name).copied().unwrap_or(0);
        if drivers[0].name.contains('.') {
            since = since.max(UNKNOWN_ARRIVAL);
        }
        for (i, pair) in waypoints.windows(2).enumerate() {
            planner.begin_segment(SegmentKind::Trunk(i), pair[0], pair[1]);
            since = planner
                .plan_pair(pair[0], pair[1], width, &keep, since)
                .map_err(|e| format!("segment {:?} -> {:?}: {e}", pair[0], pair[1]))?;
            planner.end_segment();
            // The gate joint between pairs is one more dust cell.
            since = since.saturating_add(1);
        }
        for g in gates {
            planner.plan_column(&g.name, g.anchor, width)?;
        }
        for (port, run, junction, is_driver, port_anchor) in &branches {
            // The junction must have survived as plain dust on the trunk
            // (a flipped corner or a crossing window would have eaten it).
            if !planner
                .real
                .fragment
                .get(junction)
                .is_some_and(|b| rblocks::is_dust(b))
            {
                return Err(format!(
                    "branch for `{port}`: junction {:?} did not survive as plain dust on the \
                     trunk; add a gate to shift the join",
                    junction
                ));
            }
            let (a, b) = if *is_driver {
                (*port_anchor, *junction)
            } else {
                (*junction, *port_anchor)
            };
            planner.begin_segment(SegmentKind::Branch(port.clone()), a, b);
            // A SINK branch opens with a forced diode at the junction, so it
            // starts fresh; a DRIVER branch starts at its own adapter's debt.
            // (Its exit reserve is already registered above when the far end is
            // a sink anchor with an adapter.)
            let since0 = if *is_driver {
                adapter_debt.get(port).copied().unwrap_or(0)
            } else {
                0
            };
            planner
                .plan_run(run, &BTreeSet::new(), since0, !*is_driver, *is_driver)
                .map_err(|e| format!("branch for `{port}`: {e}"))?;
            planner.end_segment();
        }
        let mut real = planner.finish();

        // TWO STRUCTURAL INVARIANTS, checked here because this is the ONLY
        // place a bus's geometry comes from. A "routed" bus with nothing built
        // is the worst possible outcome — green status, empty layer, and a
        // viewer that trusts the status shows nothing and says everything is
        // fine. Make it unrepresentable rather than merely unlikely.
        if real.fragment.is_empty() {
            return Err(format!(
                "internal: the plan for {:?} -> {:?} produced NO cells. A routed bus always \
                 builds something; refusing rather than reporting an empty layer as routed",
                waypoints[0],
                waypoints[waypoints.len() - 1]
            ));
        }
        // A gate is a CHECKPOINT: the realized path must actually pass through
        // it. `plan_column` lays the joint, so a missing gate cell means the
        // column was never planned — the waypoint was silently skipped.
        for g in gates {
            for k in 0..width {
                let p = add(g.anchor, (0, 2 * k as i32, 0));
                if !real.fragment.contains_key(&p) {
                    return Err(format!(
                        "internal: gate `{}` was not realized — bit {k} of its checkpoint column \
                         at {:?} is absent from the route, so the bus does not pass through the \
                         gate it was given",
                        g.name, p
                    ));
                }
            }
        }

        // DRAW THE WIRE, not a trail of dots. Every dust cell above was
        // authored in the fully-spelled-out DEFAULT state — which is right for
        // interning (a bare `redstone_wire` interns a property-less state that
        // tick engines never normalise, and those cells sit INERT) but is
        // geometrically a DOT. Minecraft derives the connection state from the
        // neighbours at placement time; so do we, here, once the whole fragment
        // is known. No simulation, no bake: cheap and deterministic.
        Self::rewire_fragment(&mut real.fragment, &occ);
        for (_, _, additions) in real.amendments.iter_mut() {
            Self::rewire_fragment(additions, &occ);
        }
        Ok(real)
    }


    /// Give every dust cell in `cells` its geometrically derived connection
    /// state, reading the rest of the world out of `occ`.
    pub(super) fn rewire_fragment(cells: &mut BTreeMap<P3, String>, occ: &OccupancyIndex) {
        let outside = |q: P3| -> Option<String> { occ.cells.get(&q).map(|(b, _)| b.clone()) };
        crate::routing::engine::wire::rewire(cells, &outside);
    }


    /// Bit-to-bit lane endpoints when the two ports are CONGRUENT — same bit
    /// count, same pitch, same axis — and their shared form is NOT the
    /// canonical stack (where the dense form is cheaper than separate lanes).
    ///
    /// `None` means the forms differ, so a conversion really is needed.
    pub(super) fn congruent_lanes(
        driver: &DesignPort,
        sink: &DesignPort,
        canonical: P3,
    ) -> Option<Vec<(P3, P3)>> {
        if driver.width != sink.width || driver.width == 0 {
            return None;
        }
        if driver.step != sink.step || driver.step == canonical {
            return None;
        }
        // Every lane must run the same way, or they are not a bundle: the pair
        // has to differ on exactly the axes the pitch does NOT use, and by the
        // same amount for every bit (which congruent steps guarantee).
        let (a0, b0) = (driver.anchor, sink.anchor);
        let delta = (b0.0 - a0.0, b0.1 - a0.1, b0.2 - a0.2);
        if delta == (0, 0, 0) {
            return None;
        }
        // A lane that has to change LEVEL as well is still fine (the level
        // shift handles it), but a lane running along its own pitch axis would
        // overlap its neighbours.
        let pitch_axis = |s: P3| (s.0 != 0, s.1 != 0, s.2 != 0);
        let (px, _py, pz) = pitch_axis(driver.step);
        if (px && delta.0 != 0) || (pz && delta.2 != 0) {
            return None;
        }
        Some(
            (0..driver.width)
                .map(|k| (driver.wire(k), sink.wire(k)))
                .collect(),
        )
    }


    /// Plan the row->stack FORM ADAPTER for a port whose native geometry is a
    /// horizontal row, against the design-wide occupancy.
    ///
    /// The cells come back as a pure plan; the caller stamps them into the
    /// BUS's fragment. That ownership is the point: promotion is minimal and
    /// in-place (a horizontal row of 8 stays a horizontal row of 8 at its
    /// native pitch, inside the cell's own footprint), and the adapter — which
    /// exists only to serve one bus and reaches well outside the component —
    /// is created and RIPPED with that bus.
    pub(super) fn plan_form_adapter(
        &self,
        port: &DesignPort,
        occ: &OccupancyIndex,
        toward: Option<P3>,
        gather_end: Option<bool>,
    ) -> Result<crate::design_promote::PivotPlan, String> {
        let row: Vec<P3> = (0..port.width as i32)
            .map(|i| {
                (
                    port.anchor.0 + port.step.0 * i,
                    port.anchor.1 + port.step.1 * i,
                    port.anchor.2 + port.step.2 * i,
                )
            })
            .collect();
        // What the adapter must treat as taken: hard cells, and any halo it is
        // not exempt from (`occ` already has the endpoint instances' halos
        // suppressed, so pin access still works).
        let at = |q: P3| -> Option<String> {
            occ.cells.get(&q).map(|(b, _)| b.clone()).or_else(|| {
                occ.halos
                    .get(&q)
                    .map(|i| format!("the influence halo of `{i}`"))
            })
        };
        // Grow AWAY from the owning instance's body, so the adapter leaves the
        // component instead of burrowing into it.
        let away = port
            .name
            .split_once('.')
            .and_then(|(inst, _)| self.instances.iter().find(|i| i.name == inst))
            .map(|inst| {
                let blocks = self.placed_instance_blocks(inst);
                let n = blocks.len().max(1) as i64;
                let (sx, sy, sz) = blocks.keys().fold((0i64, 0i64, 0i64), |a, q| {
                    (a.0 + q.0 as i64, a.1 + q.1 as i64, a.2 + q.2 as i64)
                });
                ((sx / n) as i32, (sy / n) as i32, (sz / n) as i32)
            })
            .unwrap_or(port.anchor);
        // A port that DRIVES the fabric flows out of the row into the column;
        // a sink flows the other way.
        let flow_out = port.direction == PortDirection::Input;
        // Where the bus has to GO from here: the adapter's column head should
        // land on the side facing its partner, or the transport leg pays for
        // the detour. This is the end-to-end half of the cost — a cheap gather
        // that forces an expensive run is not cheap.
        crate::design_promote::plan_pivot(&row, port.step, away, flow_out, &at, toward, gather_end)
            .map_err(|e| format!("port `{}`: {e}", port.name))
    }


    /// Plan the trunk as a throwaway probe and report the runs it actually
    /// laid down. Branch junctions are derived from THESE runs, not from the
    /// x-first template guess: a pair that had to detour around an obstacle
    /// ends up nowhere near its template, and a junction chosen off the guess
    /// would not exist on the real trunk.
    ///
    /// The probe is deterministic, so the real pass reproduces its geometry
    /// exactly (the only difference is the `keep` set, which changes whether a
    /// refresh repeater may land on a junction cell, never the corridor).
    pub(super) fn probe_trunk_runs(
        &self,
        exclude: Option<&str>,
        style: &BusStyle,
        occ: &OccupancyIndex,
        waypoints: &[P3],
        width: u8,
    ) -> Result<Vec<RunInfo>, String> {
        let mut probe = Planner::new(self, exclude, style, occ);
        let mut since = 0u32;
        for (i, pair) in waypoints.windows(2).enumerate() {
            probe.begin_segment(SegmentKind::Trunk(i), pair[0], pair[1]);
            since = probe
                .plan_pair(pair[0], pair[1], width, &BTreeSet::new(), since)
                .map_err(|e| format!("segment {:?} -> {:?}: {e}", pair[0], pair[1]))?;
            probe.end_segment();
            since = since.saturating_add(1);
        }
        Ok(probe
            .finish()
            .segments
            .iter()
            .flat_map(|s| s.runs.clone())
            .collect())
    }


    /// The trunk's straight runs from its waypoint chain, choosing the
    /// x-first corner for non-straight pairs (deterministic; the planner
    /// may flip a congested corner z-first at plan time).
    #[allow(dead_code)]
    pub(super) fn trunk_geometry(waypoints: &[P3], width: u8) -> Result<Vec<RunInfo>, String> {
        let mut runs = Vec::new();
        for pair in waypoints.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a == b {
                return Err(format!("segment {:?} -> {:?}: zero length", a, b));
            }
            if a.2 == b.2 && a.0 != b.0 {
                runs.push(RunInfo {
                    along_x: true,
                    fixed: a.2,
                    y0: a.1,
                    from: a.0,
                    to: b.0,
                    width,
                });
            } else if a.0 == b.0 && a.2 != b.2 {
                runs.push(RunInfo {
                    along_x: false,
                    fixed: a.0,
                    y0: a.1,
                    from: a.2,
                    to: b.2,
                    width,
                });
            } else {
                runs.push(RunInfo {
                    along_x: true,
                    fixed: a.2,
                    y0: a.1,
                    from: a.0,
                    to: b.0,
                    width,
                });
                runs.push(RunInfo {
                    along_x: false,
                    fixed: b.0,
                    y0: a.1,
                    from: a.2,
                    to: b.2,
                    width,
                });
            }
        }
        Ok(runs)
    }


    /// Find the trunk run an extra endpoint can join with one
    /// perpendicular straight shot; returns the branch run and the
    /// junction cell (bit 0) on the trunk.
    pub(super) fn branch_geometry(
        trunk: &[RunInfo],
        port: &DesignPort,
        is_driver: bool,
    ) -> Result<(RunInfo, P3), String> {
        let s = port.anchor;
        for r in trunk {
            if r.y0 != s.1 {
                continue;
            }
            let (along_coord, cross_coord) = if r.along_x { (s.0, s.2) } else { (s.2, s.0) };
            if cross_coord == r.fixed || !r.strictly_inside(along_coord, 2) {
                continue;
            }
            let junction = if r.along_x {
                (s.0, s.1, r.fixed)
            } else {
                (r.fixed, s.1, s.2)
            };
            let (from, to) = if is_driver {
                (cross_coord, r.fixed)
            } else {
                (r.fixed, cross_coord)
            };
            let run = RunInfo {
                along_x: !r.along_x,
                fixed: along_coord,
                y0: s.1,
                from,
                to,
                width: port.width,
            };
            return Ok((run, junction));
        }
        Err(format!(
            "no trunk run aligns with `{}` at {:?} (needs a perpendicular straight shot into \
             the trunk interior); add a gate",
            port.name, s
        ))
    }

}
