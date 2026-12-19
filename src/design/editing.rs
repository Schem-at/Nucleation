use super::planner::{Planner, UNKNOWN_ARRIVAL};
use super::types::{
    cell_bounds, transform_pos, BusState, CellDef, Gate, GateMoveReport, MoveReport, SegmentKind,
    P3,
};
use super::Design;
use std::collections::BTreeSet;

impl Design {
    /// Move (and optionally re-rotate) an instance layer. Computes the
    /// AFFECTED bus set — routed buses whose fragments intersect the old
    /// or new footprint + influence halo, plus every already-`FAILED` bus
    /// (a move may have unblocked it) — rips exactly that set and
    /// co-reroutes it deterministically in name order with bounded retry
    /// rounds. Unroutable buses end `FAILED(reason)`.
    pub fn move_instance(&mut self, name: &str, at: P3, rot_y: i32) -> Result<MoveReport, String> {
        if rot_y.rem_euclid(90) != 0 {
            return Err(format!("rot_y must be a multiple of 90, got {rot_y}"));
        }
        let idx = self
            .instances
            .iter()
            .position(|i| i.name == name)
            .ok_or_else(|| format!("unknown instance `{name}`"))?;
        let rev0 = self.layer_revision();
        let old_region = self.instance_region(idx);
        // The move itself always succeeds.
        self.instances[idx].at = at;
        self.instances[idx].rot_y = rot_y.rem_euclid(360);
        let new_region = self.instance_region(idx);

        // Buses WIRED to this instance move with it: their endpoint anchors
        // are derived from the instance transform, so a bus that keeps its old
        // fragment is now wired to where the ports USED to be. This must not
        // depend on the fragment intersecting the region — a cell that
        // declares explicit `keepouts` can have a halo that excludes the very
        // cell its port's bus leaves along, and then the fragment test misses
        // it. That was the "I moved a component and the bus didn't update"
        // bug: the geometry silently kept pointing at the old position.
        let mut affected: BTreeSet<String> = self.buses_wired_to(name);
        for bus in self.buses.values() {
            match &bus.state {
                BusState::Routed => {
                    if bus
                        .fragment
                        .keys()
                        .any(|p| old_region.contains(p) || new_region.contains(p))
                    {
                        affected.insert(bus.name.clone());
                    }
                }
                // A FAILED bus is re-attempted on every move: the drag that
                // blocked it can also be the drag that unblocks it.
                BusState::Failed(_) => {
                    affected.insert(bus.name.clone());
                }
                BusState::Intended => {}
            }
        }
        Ok(self.co_reroute(affected, rev0))
    }


    /// Buses whose declaration names a port OF this instance (`inst.port`) —
    /// the buses an instance carries with it when it moves, and the ones that
    /// cannot survive its removal.
    pub(super) fn buses_wired_to(&self, instance: &str) -> BTreeSet<String> {
        let prefix = format!("{instance}.");
        self.buses
            .values()
            .filter(|b| {
                b.driver_names()
                    .iter()
                    .chain(b.sinks.iter())
                    .any(|p| p.starts_with(&prefix))
            })
            .map(|b| b.name.clone())
            .collect()
    }


    /// Footprint + influence halo of an instance, as a cell set.
    pub(super) fn instance_region(&self, idx: usize) -> BTreeSet<P3> {
        let inst = &self.instances[idx];
        let cell = &self.cells[&inst.cell];
        let bbox = cell_bounds(&cell.schematic);
        let map = |p: P3| transform_pos(p, bbox.min, bbox.max, inst.rot_y, inst.at);
        let mut region = BTreeSet::new();
        for (bp, bs) in self.instance_local_blocks(inst) {
            if crate::universal_schematic::is_air(bs.get_name()) {
                continue;
            }
            region.insert(map(bp));
        }
        for (min, max) in Self::halo_boxes(cell, bbox.min, bbox.max) {
            let a = map(min);
            let b = map(max);
            let (lo, hi) = (
                (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2)),
                (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2)),
            );
            for x in lo.0..=hi.0 {
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        region.insert((x, y, z));
                    }
                }
            }
        }
        region
    }


    /// The influence-halo boxes of a cell, untransformed:
    /// `PhysicalContract.keepouts` where declared, else the cell bounds
    /// grown by one (electrical clearance — dust one step up/down shorts
    /// without sharing a cell).
    pub(super) fn halo_boxes(cell: &CellDef, min: P3, max: P3) -> Vec<(P3, P3)> {
        if cell.contract.physical.keepouts.is_empty() {
            vec![(
                (min.0 - 1, min.1 - 1, min.2 - 1),
                (max.0 + 1, max.1 + 1, max.2 + 1),
            )]
        } else {
            cell.contract
                .physical
                .keepouts
                .iter()
                .map(|k| (k.min, k.max))
                .collect()
        }
    }


    /// Rip and co-reroute a bus set: deterministic name order (seeded by
    /// the BTree ordering), bounded negotiation rounds — a bus that fails
    /// because a peer's fresh fragment contested its cells is retried
    /// after the peers commit. No exceptions: survivors are `Routed`,
    /// the rest `FAILED(reason)`.
    pub(super) fn co_reroute(&mut self, affected: BTreeSet<String>, rev0: u64) -> MoveReport {
        const ROUNDS: usize = 3;
        for name in &affected {
            let _ = self.rip(name);
        }
        let mut pending: Vec<String> = affected.iter().cloned().collect();
        let mut report = MoveReport::default();
        for round in 0..ROUNDS {
            let mut still = Vec::new();
            for name in &pending {
                match self.reroute_one(name) {
                    BusState::Routed => report.rerouted.push(name.clone()),
                    BusState::Failed(_) => still.push(name.clone()),
                    BusState::Intended => {}
                }
            }
            let no_progress = still.len() == pending.len();
            pending = still;
            if pending.is_empty() || (no_progress && round > 0) {
                break;
            }
        }
        for name in &affected {
            if let Some(BusState::Failed(reason)) = self.bus_state(name) {
                report.failed.push((name.clone(), reason.clone()));
            }
        }
        // The redraw set is MEASURED from the revision stamps, not inferred
        // from `affected`: it also picks up buses that were never ripped but
        // had a crossing station amended into them by a peer's fresh route.
        report.changed = self.changed_layers_since(rev0);
        report
    }


    /// Re-realize one bus from its stored declaration. The bus keeps its
    /// endpoints, gates, style and rule; only the fragment is rebuilt.
    pub(super) fn reroute_one(&mut self, name: &str) -> BusState {
        let Some(layer) = self.buses.get(name) else {
            return BusState::Intended;
        };
        let driver_names = layer.driver_names();
        let sink_names = layer.sinks.clone();
        let gates = layer.gates.clone();
        let style = layer.style.clone();
        // The bit mapping is part of the bus's INTENT: a reroute keeps it, so a
        // width-adapted bus never silently re-pairs its bits.
        let width_map = layer.width_map.clone();
        let mut driver_ports = Vec::new();
        for dn in &driver_names {
            match self.resolve_port(dn) {
                Ok(p) => driver_ports.push(p),
                Err(why) => {
                    let state = BusState::Failed(format!("driver port `{dn}`: {why}"));
                    self.touch_bus(name);
                    self.buses.get_mut(name).unwrap().state = state.clone();
                    return state;
                }
            }
        }
        let mut sink_ports = Vec::new();
        for sn in &sink_names {
            match self.resolve_port(sn) {
                Ok(p) => sink_ports.push(p),
                Err(why) => {
                    let state = BusState::Failed(format!("sink port `{sn}`: {why}"));
                    self.touch_bus(name);
                    self.buses.get_mut(name).unwrap().state = state.clone();
                    return state;
                }
            }
        }
        match self.realize(
            Some(name),
            &driver_ports,
            &sink_ports,
            &gates,
            &style,
            width_map.as_ref(),
        ) {
            Ok(real) => {
                self.touch_bus(name);
                let layer = self.buses.get_mut(name).unwrap();
                Self::fill_layer(layer, real.fragment, real.segments, real.gate_cells);
                self.apply_amendments(real.amendments);
                // Same gate as the fresh-declaration path: a reroute that lays
                // non-conducting geometry has not rerouted anything.
                self.accept_if_conducting(name)
            }
            Err(reason) => {
                self.touch_bus(name);
                let layer = self.buses.get_mut(name).unwrap();
                layer.fragment.clear();
                layer.runs.clear();
                layer.segments.clear();
                layer.gate_cells.clear();
                layer.state = BusState::Failed(reason.clone());
                BusState::Failed(reason)
            }
        }
    }


    /// Add a gate to an existing bus (splitting the segment it lands in)
    /// and re-realize the bus. Returns the resulting state.
    pub fn add_gate(
        &mut self,
        bus: &str,
        name: &str,
        anchor: P3,
        step: P3,
    ) -> Result<BusState, String> {
        let layer = self
            .buses
            .get(bus)
            .ok_or_else(|| format!("unknown bus `{bus}`"))?;
        if layer.gates.iter().any(|g| g.name == name) {
            return Err(format!("bus `{bus}` already has a gate `{name}`"));
        }
        // Insert position: the trunk waypoint pair the anchor is nearest
        // to (Manhattan distance to the pair midpoint) — deterministic.
        //
        // Resolve through `resolve_port`, NOT the declared-port table: an
        // endpoint may be an INSTANCE port (`add0.sum` -> `bcd0.bin`), which is
        // derived from the cell's contract and never appears in `self.ports`.
        // Looking only there made `add_gate` refuse every bus between two
        // placed cells — exactly the buses a user most wants a checkpoint on —
        // while `move_gate` worked fine on the same bus.
        let (driver_name, sink0_name) = (layer.driver.clone(), layer.sinks[0].clone());
        let gate_anchors: Vec<P3> = layer.gates.iter().map(|g| g.anchor).collect();
        let driver = self
            .resolve_port(&driver_name)
            .map_err(|e| format!("bus `{bus}`: driver {e}"))?;
        let sink0 = self
            .resolve_port(&sink0_name)
            .map_err(|e| format!("bus `{bus}`: sink {e}"))?;
        let mut wps = vec![driver.anchor];
        wps.extend(gate_anchors);
        wps.push(sink0.anchor);
        let mut best = (0usize, i32::MAX);
        for (i, pair) in wps.windows(2).enumerate() {
            let mid = (
                (pair[0].0 + pair[1].0) / 2,
                (pair[0].1 + pair[1].1) / 2,
                (pair[0].2 + pair[1].2) / 2,
            );
            let dist =
                (anchor.0 - mid.0).abs() + (anchor.1 - mid.1).abs() + (anchor.2 - mid.2).abs();
            if dist < best.1 {
                best = (i, dist);
            }
        }
        let layer = self.buses.get_mut(bus).unwrap();
        layer.gates.insert(
            best.0,
            Gate {
                name: name.to_string(),
                anchor,
                step,
            },
        );
        let _ = self.rip(bus);
        Ok(self.reroute_one(bus))
    }


    /// Undo a port declaration.
    ///
    /// A DESIGN port (`declare_input` / `declare_output`) is a document entry
    /// and this removes it. An INSTANCE port (`inst.port`) is derived from the
    /// cell's contract and cannot be removed — what a UI means there is
    /// "return it to Executor mode", which is
    /// [`Design::set_port_mode`]; this says so rather than silently doing
    /// nothing.
    ///
    /// GATES AND ENDPOINTS ARE NOT THE SAME THING. Removing a gate relaxes a
    /// constraint: the bus survives and re-routes straighter
    /// ([`Design::remove_gate`]). Removing an ENDPOINT changes the netlist: the
    /// bus loses a terminal, so every bus that named this port is DELETED, and
    /// they are returned so a UI can say which. Nothing is blurred, and nothing
    /// is deleted silently: pass `force = false` to be refused with the list
    /// instead, and confirm first.
    ///
    /// Returns `(removed buses, reroute outcome for the buses that merely used
    /// the space)`.
    pub fn remove_port(
        &mut self,
        name: &str,
        force: bool,
    ) -> Result<(Vec<String>, MoveReport), String> {
        let rev0 = self.layer_revision();
        if !self.ports.contains_key(name) {
            if name.contains('.') {
                return Err(format!(
                    "`{name}` is an INSTANCE port derived from its cell's contract, not a \
                     declaration, so there is nothing to remove. To undo its promotion, set it \
                     back to Executor mode (`set_port_mode`); to remove the port itself, remove \
                     the instance"
                ));
            }
            return Err(format!(
                "unknown port `{name}` (declared: {})",
                if self.ports.is_empty() {
                    "none".to_string()
                } else {
                    self.ports.keys().cloned().collect::<Vec<_>>().join(", ")
                }
            ));
        }
        let doomed: Vec<String> = self
            .buses
            .values()
            .filter(|b| {
                b.driver_names()
                    .iter()
                    .chain(b.sinks.iter())
                    .any(|p| p == name)
            })
            .map(|b| b.name.clone())
            .collect();
        if !force && !doomed.is_empty() {
            return Err(format!(
                "port `{name}` is an ENDPOINT of {} bus(es) ({}); removing it changes the netlist, \
                 so those buses would be deleted. Re-run with force to confirm, or re-point them \
                 first",
                doomed.len(),
                doomed.join(", ")
            ));
        }
        for b in &doomed {
            self.touch_bus(b);
            self.buses.remove(b);
        }
        self.ports.remove(name);
        // Freeing the port's space may unblock a bus that failed near it.
        let affected: BTreeSet<String> = self
            .buses
            .values()
            .filter(|b| matches!(b.state, BusState::Failed(_)))
            .map(|b| b.name.clone())
            .collect();
        Ok((doomed, self.co_reroute(affected, rev0)))
    }


    /// Remove a gate by INDEX (its position in the bus's gate list) and
    /// re-realize the bus, so the two spans it separated MERGE and are routed
    /// as one.
    ///
    /// Removing a gate RELAXES a constraint, so the result should be shorter
    /// and straighter — not the two old legs stitched together. That is why
    /// this re-plans the merged span from scratch instead of splicing: with the
    /// waypoint gone, `A -> gate -> C` becomes the single pair `A -> C`, which
    /// the templates take as one straight run or one L.
    ///
    /// The bus survives either way: an unroutable result leaves it
    /// `FAILED(reason)`, visible, never half-routed. The change is in the
    /// changed-layer report ([`Design::changed_layers_since`]) like every other
    /// mutation.
    ///
    /// See also [`Design::remove_port`]: a gate and an endpoint are NOT the
    /// same thing, and deleting them means different things.
    pub fn remove_gate(&mut self, bus: &str, index: usize) -> Result<GateMoveReport, String> {
        let rev0 = self.layer_revision();
        let layer = self
            .buses
            .get(bus)
            .ok_or_else(|| format!("unknown bus `{bus}`"))?;
        let n = layer.gates.len();
        if index >= n {
            return Err(format!(
                "bus `{bus}` has {n} gate(s) ({}), so there is no gate at index {index}",
                if n == 0 {
                    "none".to_string()
                } else {
                    layer
                        .gates
                        .iter()
                        .map(|g| format!("`{}`", g.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            ));
        }
        self.buses.get_mut(bus).unwrap().gates.remove(index);
        let _ = self.rip(bus);
        let state = self.reroute_one(bus);
        Ok(GateMoveReport {
            state,
            rerouted_segments: self.buses[bus].segments.len(),
            changed: self.changed_layers_since(rev0),
        })
    }


    /// Remove a gate by NAME — the same as [`Design::remove_gate`], for a UI
    /// that tracks gates by their label rather than their order.
    pub fn remove_gate_named(&mut self, bus: &str, gate: &str) -> Result<GateMoveReport, String> {
        let layer = self
            .buses
            .get(bus)
            .ok_or_else(|| format!("unknown bus `{bus}`"))?;
        let index = layer
            .gates
            .iter()
            .position(|g| g.name == gate)
            .ok_or_else(|| {
                format!(
                    "bus `{bus}` has no gate `{gate}` (has: {})",
                    layer
                        .gates
                        .iter()
                        .map(|g| g.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
        self.remove_gate(bus, index)
    }


    /// Drag a gate: the anchor moves unconditionally (the document's
    /// truth), then EXACTLY the two segments adjacent to the gate are
    /// ripped and rerouted atomically against the design-wide occupancy.
    /// An unroutable move leaves the bus `FAILED(reason)` with the
    /// fragment cleared — visible, never half-routed.
    pub fn move_gate(
        &mut self,
        bus: &str,
        gate: &str,
        anchor: P3,
    ) -> Result<GateMoveReport, String> {
        let rev0 = self.layer_revision();
        let layer = self
            .buses
            .get(bus)
            .ok_or_else(|| format!("unknown bus `{bus}`"))?;
        let gi = layer
            .gates
            .iter()
            .position(|g| g.name == gate)
            .ok_or_else(|| format!("bus `{bus}` has no gate `{gate}`"))?;
        let was_routed = layer.state == BusState::Routed && !layer.segments.is_empty();
        // Trunk waypoints BEFORE the move (gate gi is waypoint gi+1).
        let old_wps: Option<(P3, P3)> = if was_routed {
            let seg_a = layer
                .segments
                .iter()
                .find(|s| s.kind == SegmentKind::Trunk(gi));
            let seg_b = layer
                .segments
                .iter()
                .find(|s| s.kind == SegmentKind::Trunk(gi + 1));
            match (seg_a, seg_b) {
                (Some(a), Some(b)) => Some((a.a, b.b)),
                _ => None,
            }
        } else {
            None
        };
        self.buses.get_mut(bus).unwrap().gates[gi].anchor = anchor;

        let Some((wp_before, wp_after)) = old_wps else {
            // No per-segment record (unrouted, FAILED, or a loaded
            // document): whole-bus reroute.
            let _ = self.rip(bus);
            let state = self.reroute_one(bus);
            let n = self.buses[bus].segments.len();
            return Ok(GateMoveReport {
                state,
                rerouted_segments: n,
                changed: self.changed_layers_since(rev0),
            });
        };

        // A branch whose junction rides an affected trunk segment moves
        // with it: fall back to the whole-bus reroute in that case.
        let layer = &self.buses[bus];
        let seg_a_idx = layer
            .segments
            .iter()
            .position(|s| s.kind == SegmentKind::Trunk(gi))
            .unwrap();
        let seg_b_idx = layer
            .segments
            .iter()
            .position(|s| s.kind == SegmentKind::Trunk(gi + 1))
            .unwrap();
        let branch_rides = layer.segments.iter().any(|s| {
            matches!(s.kind, SegmentKind::Branch(_))
                && [seg_a_idx, seg_b_idx].iter().any(|&i| {
                    let t = &layer.segments[i];
                    t.cells.contains(&s.a)
                        || t.cells.contains(&s.b)
                        || t.runs.iter().any(|r| {
                            let (jx, jz) = if r.along_x {
                                (s.a.0, s.a.2)
                            } else {
                                (s.a.2, s.a.0)
                            };
                            jz == r.fixed && r.strictly_inside(jx, 0)
                        })
                })
        });
        if branch_rides {
            let _ = self.rip(bus);
            let state = self.reroute_one(bus);
            let n = self.buses[bus].segments.len();
            return Ok(GateMoveReport {
                state,
                rerouted_segments: n,
                changed: self.changed_layers_since(rev0),
            });
        }

        // Rip exactly the two adjacent segments + the gate's joint column.
        let mut ripped: BTreeSet<P3> = BTreeSet::new();
        ripped.extend(layer.segments[seg_a_idx].cells.iter().copied());
        ripped.extend(layer.segments[seg_b_idx].cells.iter().copied());
        if let Some(cells) = layer.gate_cells.get(gate) {
            ripped.extend(cells.iter().copied());
        }
        let width = layer
            .segments
            .get(seg_a_idx)
            .and_then(|s| s.runs.first())
            .map(|r| r.width)
            .unwrap_or(1);
        let style = layer.style.clone();

        let endpoints: Vec<String> = layer
            .driver_names()
            .into_iter()
            .chain(layer.sinks.iter().cloned())
            .collect();
        let occ = self.occupancy_for_plan(&ripped, &self.halo_exempt(&endpoints));
        let mut planner = Planner::new(self, Some(bus), &style, &occ);
        let plan = (|| -> Result<(), String> {
            // The strength entering a mid-bus segment is unknown — the geometry
            // upstream belongs to somebody else's route — so there is nothing to
            // measure and a conservative half-budget arrival stands in.
            planner.begin_segment(SegmentKind::Trunk(gi), wp_before, anchor);
            let since =
                planner.plan_pair(wp_before, anchor, width, &BTreeSet::new(), UNKNOWN_ARRIVAL)?;
            planner.end_segment();
            planner.begin_segment(SegmentKind::Trunk(gi + 1), anchor, wp_after);
            planner.plan_pair(
                anchor,
                wp_after,
                width,
                &BTreeSet::new(),
                since.saturating_add(1),
            )?;
            planner.end_segment();
            planner.plan_column(gate, anchor, width)
        })();
        let real = planner.finish();

        match plan {
            Ok(()) => {
                self.touch_bus(bus);
                let layer = self.buses.get_mut(bus).unwrap();
                for p in &ripped {
                    layer.fragment.remove(p);
                }
                layer.fragment.extend(real.fragment);
                let mut new_segments = real.segments;
                layer.segments[seg_a_idx] = new_segments.remove(0);
                layer.segments[seg_b_idx] = new_segments.remove(0);
                layer.gate_cells.insert(
                    gate.to_string(),
                    real.gate_cells.get(gate).cloned().unwrap_or_default(),
                );
                layer.runs = layer.segments.iter().flat_map(|s| s.runs.clone()).collect();
                self.apply_amendments(real.amendments);
                Ok(GateMoveReport {
                    state: BusState::Routed,
                    rerouted_segments: 2,
                    changed: self.changed_layers_since(rev0),
                })
            }
            Err(reason) => {
                let reason = format!(
                    "segment {:?} -> {:?} -> {:?} (gate `{gate}`): {reason}",
                    wp_before, anchor, wp_after
                );
                self.touch_bus(bus);
                let layer = self.buses.get_mut(bus).unwrap();
                layer.fragment.clear();
                layer.runs.clear();
                layer.segments.clear();
                layer.gate_cells.clear();
                layer.state = BusState::Failed(reason.clone());
                Ok(GateMoveReport {
                    state: BusState::Failed(reason),
                    rerouted_segments: 2,
                    changed: self.changed_layers_since(rev0),
                })
            }
        }
    }


    /// Rip a bus: clear its fragment and return it to `Intended`. Station
    /// amendments stamped into OTHER buses by crossings stay (they remain
    /// electrically sound straight-line refreshes).
    pub fn rip(&mut self, name: &str) -> Result<(), String> {
        if !self.buses.contains_key(name) {
            return Err(format!("unknown bus `{name}`"));
        }
        self.touch_bus(name);
        let bus = self.buses.get_mut(name).expect("checked above");
        bus.fragment.clear();
        bus.runs.clear();
        bus.segments.clear();
        bus.gate_cells.clear();
        bus.state = BusState::Intended;
        Ok(())
    }


    /// Re-realize a bus from its stored declaration (endpoints, gates, style
    /// and rule all kept). The counterpart to [`Design::rip`]: rip to free
    /// the space, reroute to try again once the obstacle moved.
    pub fn reroute(&mut self, name: &str) -> Result<BusState, String> {
        if !self.buses.contains_key(name) {
            return Err(format!("unknown bus `{name}`"));
        }
        let _ = self.rip(name);
        Ok(self.reroute_one(name))
    }


    /// Delete a bus outright: its fragment AND its declaration. Unlike
    /// [`Design::rip`] (which keeps the declaration so it can be rerouted),
    /// the name becomes free again.
    pub fn remove_bus(&mut self, name: &str) -> Result<(), String> {
        self.rip(name)?; // stamps the layer as changed
        self.buses.remove(name);
        Ok(())
    }

}
