use super::types::{
    cell_bounds, chebyshev, clearance_scan, is_live_mech, short_key, transform_pos,
    transform_state, BusCostVector, BusLayer, BusState, DesignCheck, DesignPort, FragmentView,
    Instance, Occupant, PortMode, SegmentKind, P3,
};
use super::Design;
use crate::io_contract::{CellContract, LayoutFunction, PortDirection};
use crate::routing::engine::blocks as rblocks;
use crate::UniversalSchematic;
use std::collections::{BTreeMap, BTreeSet};

impl Design {
    /// One instance's non-air blocks in WORLD space, transform applied.
    ///
    /// The single definition of "where an instance's blocks actually are",
    /// shared by [`Design::flatten`] and
    /// [`Design::instance_blocks_json`] so a viewer can never disagree with an
    /// export about an instance's position.
    pub(super) fn placed_instance_blocks(&self, inst: &Instance) -> BTreeMap<P3, crate::BlockState> {
        let cell = &self.cells[&inst.cell];
        let bbox = cell_bounds(&cell.schematic);
        let mut out = BTreeMap::new();
        for (bp, bs) in self.instance_local_blocks(inst) {
            if crate::universal_schematic::is_air(bs.get_name()) {
                continue;
            }
            let p = transform_pos(bp, bbox.min, bbox.max, inst.rot_y, inst.at);
            out.insert(p, transform_state(&bs, inst.rot_y));
        }
        // A PROMOTED port's dust is authored before any bus exists, so in
        // isolation it is correctly a dot; once a bus lands on it, it must be
        // drawn connected. This is the single definition of where an instance's
        // blocks are — shared by `flatten` and `instance_blocks_json` — so
        // deriving here is what keeps a viewer and an export agreeing about it.
        //
        // ONLY the promotion patch's OWN cells. A placed cell is a verified
        // black box: its interior wire states were authored by whoever built
        // it, over blocks the wire model does not classify, and rewriting them
        // breaks working redstone — measured, when this pass covered every dust
        // in the body it turned the ADD007 -> BINTOBCD001 chain's arithmetic
        // wrong (1+1 read 0).
        let ours: BTreeSet<P3> = inst
            .port_modes
            .values()
            .filter(|o| o.mode == PortMode::Bus)
            .flat_map(|o| o.patch.writes.keys())
            .map(|bp| transform_pos(*bp, bbox.min, bbox.max, inst.rot_y, inst.at))
            .collect();
        let dust: Vec<P3> = out
            .iter()
            .filter(|(p, b)| ours.contains(p) && rblocks::is_dust(&b.to_string()))
            .map(|(p, _)| *p)
            .collect();
        if !dust.is_empty() {
            let mine: BTreeMap<P3, String> = out.iter().map(|(p, b)| (*p, b.to_string())).collect();
            let at = |q: P3| -> Option<String> {
                mine.get(&q).cloned().or_else(|| self.neighbour_block(q))
            };
            for p in dust {
                let power = crate::routing::engine::wire::power_of(&mine[&p]);
                let derived = crate::routing::engine::wire::derive(p, power, &at);
                if let Ok(bs) = crate::BlockState::from_block_string(&derived) {
                    out.insert(p, bs);
                }
            }
        }
        out
    }


    /// The block at `p` from the layers that can sit beside an instance: the
    /// routed bus fragments and the loose layer. Other INSTANCES are skipped on
    /// purpose — influence halos keep two of them from ever touching, so paying
    /// to scan them all on every neighbour lookup would buy nothing.
    pub(super) fn neighbour_block(&self, p: P3) -> Option<String> {
        for bus in self.buses.values() {
            if let Some(b) = bus.fragment.get(&p) {
                return Some(b.clone());
            }
        }
        self.base
            .get_block(p.0, p.1, p.2)
            .filter(|b| !crate::universal_schematic::is_air(b.get_name()))
            .map(|b| b.to_string())
    }


    /// `[[x,y,z,"block"],..]` for ONE bus layer's cells.
    ///
    /// Exists for live re-routing: fetching a single changed bus through
    /// [`Design::flatten`] means rebuilding every layer in the document (~22ms
    /// on a real design) to read back a few hundred cells. This reads the bus's
    /// own fragment directly. An unrouted bus has no cells and yields `[]` —
    /// that is a legal answer, not an error, so a caller can poll a bus it just
    /// failed to route without special-casing.
    ///
    /// Positional array-of-arrays rather than `{"at":..,"block":..}` on purpose:
    /// the whole point is byte volume across the bridge.
    pub fn bus_blocks_json(&self, name: &str) -> Result<String, String> {
        let bus = self
            .buses
            .get(name)
            .ok_or_else(|| format!("unknown bus `{name}`"))?;
        Ok(Self::cells_json(
            bus.fragment.iter().map(|(p, b)| (*p, b.as_str())),
        ))
    }


    /// `[[x,y,z,"block"],..]` for ONE instance's placed blocks, transform
    /// applied. Same reasoning as [`Design::bus_blocks_json`].
    pub fn instance_blocks_json(&self, name: &str) -> Result<String, String> {
        let inst = self
            .instances
            .iter()
            .find(|i| i.name == name)
            .ok_or_else(|| format!("unknown instance `{name}`"))?;
        let placed: Vec<(P3, String)> = self
            .placed_instance_blocks(inst)
            .into_iter()
            .map(|(p, b)| (p, b.to_string()))
            .collect();
        Ok(Self::cells_json(
            placed.iter().map(|(p, b)| (*p, b.as_str())),
        ))
    }


    /// Render `(pos, block)` pairs as `[[x,y,z,"block"],..]`.
    pub(super) fn cells_json<'a>(cells: impl Iterator<Item = (P3, &'a str)>) -> String {
        let items: Vec<String> = cells
            .map(|(p, b)| {
                // Block states are `ns:name[k=v,..]` — no quotes to escape in
                // practice, but go through the serializer rather than trusting
                // that: a malformed state must not be able to forge JSON.
                let block = serde_json::to_string(b).unwrap_or_else(|_| "\"\"".to_string());
                format!("[{},{},{},{}]", p.0, p.1, p.2, block)
            })
            .collect();
        format!("[{}]", items.join(","))
    }


    /// Collapse the layer stack into ONE self-describing schematic: the
    /// loose layer stays in the base regions, every instance becomes region
    /// `inst:{name}`, every routed bus region `bus:{name}`, and the merged
    /// transformed contract is embedded in the metadata — the artifact is
    /// itself placeable as a cell.
    pub fn flatten(&self) -> Result<UniversalSchematic, String> {
        let mut flat = self.base.clone();
        flat.metadata.name = Some(self.name.clone());

        for inst in &self.instances {
            let region = format!("inst:{}", inst.name);
            for (p, state) in self.placed_instance_blocks(inst) {
                if !flat.set_block_in_region(&region, p.0, p.1, p.2, &state) {
                    return Err(format!(
                        "flatten: could not place {state} at {p:?} in region {region}"
                    ));
                }
            }
        }

        for bus in self.buses.values() {
            if bus.state != BusState::Routed {
                continue;
            }
            let region = format!("bus:{}", bus.name);
            for (p, b) in &bus.fragment {
                flat.try_set_block_in_region_str(&region, p.0, p.1, p.2, b)?;
            }
        }

        let contract = self.merged_contract()?;
        flat.set_cell_contract(&contract)?;
        Ok(flat)
    }


    /// The electrical artifact needed to validate one freshly routed bus.
    ///
    /// Unrelated placed instances are verified black boxes behind keepouts: the
    /// acceptance checks below explicitly discard findings inside them, and the
    /// clearance pass has already proved that this bus does not couple to them.
    /// Materialising every block of every unrelated cell here made validation
    /// scale with the whole canvas (1.8 s for one route beside ten idle cells).
    /// Keep the loose layer, every routed bus, and only the instances that own
    /// this bus's endpoints. That preserves pin-access electrical context while
    /// making validation scale with the route being accepted.
    pub(super) fn validation_flat(&self, name: &str) -> Result<UniversalSchematic, String> {
        let layer = self
            .buses
            .get(name)
            .ok_or_else(|| format!("unknown bus `{name}`"))?;
        let endpoints: Vec<String> = layer
            .driver_names()
            .into_iter()
            .chain(layer.sinks.iter().cloned())
            .collect();
        // Only the pin-access neighbourhood participates electrically in the
        // design fabric. The rest of an endpoint instance is the black box we
        // deliberately exempt below, so feeding its thousands of internal
        // cells through LVS/DRC buys no coverage. One-cell context includes the
        // terminal dust, its support/cut cells, and directional diode inputs.
        let mut pin_context: BTreeMap<String, BTreeSet<P3>> = BTreeMap::new();
        for endpoint in &endpoints {
            let Some((instance, _)) = endpoint.split_once('.') else {
                continue;
            };
            let Ok(port) = self.resolve_port(endpoint) else {
                continue;
            };
            let mut pins = port.wires();
            for bit in &port.bits {
                pins.extend(bit.lever);
                pins.extend(bit.lamp);
            }
            let context = pin_context.entry(instance.to_string()).or_default();
            for p in pins {
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        for dz in -1..=1 {
                            context.insert((p.0 + dx, p.1 + dy, p.2 + dz));
                        }
                    }
                }
            }
        }

        let mut flat = self.base.clone();
        flat.metadata.name = Some(format!("{}:{name}:validation", self.name));
        for inst in &self.instances {
            let Some(context) = pin_context.get(&inst.name) else {
                continue;
            };
            let region = format!("inst:{}", inst.name);
            for (p, state) in self.placed_instance_blocks(inst) {
                if !context.contains(&p) {
                    continue;
                }
                if !flat.set_block_in_region(&region, p.0, p.1, p.2, &state) {
                    return Err(format!(
                        "validation: could not place {state} at {p:?} in region {region}"
                    ));
                }
            }
        }
        for bus in self.buses.values() {
            if bus.state != BusState::Routed {
                continue;
            }
            let region = format!("bus:{}", bus.name);
            for (p, block) in &bus.fragment {
                flat.try_set_block_in_region_str(&region, p.0, p.1, p.2, block)?;
            }
        }
        Ok(flat)
    }


    /// The merged contract of the flattened artifact: every design port
    /// (executor-facing positions: levers for drivable inputs, connection
    /// dust for outputs) plus every instance port under `{inst}.{port}`,
    /// transformed.
    pub fn merged_contract(&self) -> Result<CellContract, String> {
        let mut builder = crate::io_contract::IoLayoutBuilder::new();
        for port in self.ports.values() {
            match port.direction {
                PortDirection::Input => {
                    let levers: Vec<P3> = port
                        .bits
                        .iter()
                        .enumerate()
                        .map(|(k, hw)| {
                            hw.lever.ok_or_else(|| {
                                format!("input `{}` bit {k} lost its lever", port.name)
                            })
                        })
                        .collect::<Result<_, String>>()?;
                    builder = builder.add_input(
                        port.name.clone(),
                        port.ty.clone(),
                        LayoutFunction::OneToOne,
                        levers,
                    )?;
                }
                PortDirection::Output => {
                    builder = builder.add_output(
                        port.name.clone(),
                        port.ty.clone(),
                        LayoutFunction::OneToOne,
                        port.wires(),
                    )?;
                }
            }
        }
        for inst in &self.instances {
            let transformed = self.instance_contract(&inst.name)?;
            for (pname, mapping) in &transformed.io.inputs {
                builder = builder.add_input(
                    format!("{}.{}", inst.name, pname),
                    mapping.io_type.clone(),
                    mapping.layout.clone(),
                    mapping.positions.clone(),
                )?;
            }
            for (pname, mapping) in &transformed.io.outputs {
                builder = builder.add_output(
                    format!("{}.{}", inst.name, pname),
                    mapping.io_type.clone(),
                    mapping.layout.clone(),
                    mapping.positions.clone(),
                )?;
            }
        }
        Ok(CellContract::new(self.name.clone(), builder.build()))
    }


    /// The LVS intent netlist of the routed buses: one net per bit, its
    /// terminals the driver and sink connection cells.
    pub fn intent_nets(&self) -> Vec<crate::routing::IntentNet> {
        use crate::routing::Pos;
        let mut nets = Vec::new();
        for bus in self.buses.values() {
            if bus.state != BusState::Routed {
                continue;
            }
            let Ok(driver) = self.resolve_port(&bus.driver) else {
                continue;
            };
            // A WIDTH-ADAPTED bus does not pair bit k with bit k: driver bit
            // `from_bit + i` drives sink bit `from_bit + i + shift`, and the
            // sink bits nothing drives are not part of any net (undriven dust is
            // logical 0, not a broken connection). Pairing by index here would
            // report the whole bus as opens and shorts.
            let (first, count, shift) = bus
                .width_map
                .as_ref()
                .map_or((0u8, driver.width, 0i32), |m| (m.from_bit, m.bits, m.shift));
            for i in 0..count {
                let bit = first + i;
                let sink_bit = bit as i32 + shift;
                // ONE net per bit: every driver (wired-OR merges stay one
                // intent net) plus every sink.
                // `resolve_port`, NOT `self.ports`: an INSTANCE port (`u0.q`) is
                // derived from the cell contract and is not in the declared-port
                // map, so looking there produced NO terminals, hence no intent
                // net, hence no LVS coverage whatsoever for any bus wired
                // between placed cells. Every such bus was silently exempt from
                // the open/short check — which is most of
                // `tests/design_routability.rs` and the whole studio use case.
                let mut terminals = Vec::new();
                for dn in bus.driver_names() {
                    if let Ok(dp) = self.resolve_port(&dn) {
                        terminals.push(dp.wire(bit));
                    }
                }
                for s in &bus.sinks {
                    if let Ok(sp) = self.resolve_port(s) {
                        terminals.push(sp.wire(sink_bit.max(0) as u8));
                    }
                }
                nets.push(crate::routing::IntentNet {
                    name: format!("{}[{}]", bus.name, bit),
                    terminals: terminals
                        .into_iter()
                        .map(|(x, y, z)| Pos::new(x, y, z))
                        .collect(),
                });
            }
        }
        nets
    }


    /// Intent nets for one bus only. Completed-route acceptance has already run
    /// mechanism-aware clearance against foreign geometry, so LVS here needs to
    /// prove this bus's lanes end-to-end and against one another—not re-extract
    /// every unrelated net on the canvas.
    pub(super) fn intent_nets_for_bus(&self, name: &str) -> Vec<crate::routing::IntentNet> {
        let prefix = format!("{name}[");
        self.intent_nets()
            .into_iter()
            .filter(|net| net.name.starts_with(&prefix))
            .collect()
    }


    /// Why this bus's realized geometry must NOT be reported as a success, if
    /// there is a reason.
    ///
    /// A ROUTE THAT REPORTS SUCCESS AND DOES NOT CONDUCT IS WORSE THAN ONE THAT
    /// HONESTLY FAILS. Until this existed, realization asked only "did every
    /// cell get placed without colliding" — a STRUCTURAL question. It never
    /// asked the electrical one: does the signal ARRIVE? The corpus found the
    /// gap with a one-wall fixture (`O03_flat_obstacle`): a flat bundle detoured
    /// around an obstacle, came back `routed`, and in simulation carried 1 of 12
    /// words, some lanes dead and some shorted together.
    ///
    /// The question is asked over the SAME extractor `check` uses, so the two
    /// can never disagree: conduction components are extracted from the emitted
    /// cells and compared against this bus's per-bit intent
    /// ([`Design::intent_nets`]). An intent net split across components is a
    /// DEAD LANE; two intent nets sharing a component are LANES SHORTED
    /// TOGETHER; both are reported as the failure they are, with the bit named.
    ///
    /// Structural DRC on the bus's own cells is folded in too, because a bus
    /// that lays an accidental repeater ring is not routed either — that is the
    /// other half of what O03 emitted.
    ///
    /// Deliberately NOT a simulation: this is symbolic reachability over placed
    /// blocks, the same cost as `check`, so it can run on every accepted route.
    pub(super) fn conduction_reason(&self, name: &str) -> Option<String> {
        let flat = match self.validation_flat(name) {
            Ok(f) => f,
            Err(e) => return Some(format!("the realized geometry could not be flattened: {e}")),
        };
        let ws = crate::routing::workspace_from_schematic(&flat);
        let lvs = crate::routing::lvs(ws.cells(), &self.intent_nets_for_bus(name));
        let prefix = format!("{name}[");
        let mine = |n: &String| n.starts_with(&prefix);
        let mut why: Vec<String> = Vec::new();

        // THE CELL BOUNDARY APPLIES HERE TOO, and forgetting it produced a
        // spectacular false positive: the ADD007 -> BINTOBCD001 chain, verified
        // 8/8 in simulation, was rejected as "all eight bits shorted". Its
        // terminals are the adder's own stacked output LAMPS, and lamps are
        // solid conductors, so the extractor merges the whole column — inside a
        // placed cell, which is a verified black box behind its keepout. A
        // finding whose every witness lies inside one instance is that cell's
        // internal business, exactly as `Design::check` already treats it.
        let bodies = self.instance_bodies();
        let port_hw = self.port_hardware_cells();
        let in_a_cell = |cells: &[crate::routing::Pos]| -> bool {
            !cells.is_empty()
                && cells.iter().all(|q| {
                    let p = (q.x, q.y, q.z);
                    bodies.iter().any(|b| b.contains(&p))
                })
        };
        // Port hardware excuses a SHORT (a lever bank merges its own bits) but
        // never an OPEN. An open's witnesses ARE the terminals, which are port
        // wires by definition, so folding port hardware in here would skip every
        // dead lane there is — including `O03_flat_obstacle`, the fixture this
        // gate was built for.
        let interior = |cells: &[crate::routing::Pos]| -> bool {
            in_a_cell(cells)
                || (!cells.is_empty() && cells.iter().all(|q| port_hw.contains(&(q.x, q.y, q.z))))
        };

        for o in &lvs.opens {
            if !mine(&o.net) || in_a_cell(&o.fragments.concat()) {
                continue;
            }
            let ends: Vec<String> = o
                .fragments
                .iter()
                .map(|f| {
                    let ps: Vec<String> = f
                        .iter()
                        .map(|p| format!("({},{},{})", p.x, p.y, p.z))
                        .collect();
                    format!("[{}]", ps.join(" "))
                })
                .collect();
            why.push(format!(
                "net `{}` does NOT conduct end to end: its terminals fall in {} separate \
                 conduction groups {} — the route was laid but the signal cannot cross",
                o.net,
                o.fragments.len(),
                ends.join(" vs ")
            ));
        }
        // A SHORT THIS ROUTE DID NOT CAUSE IS NOT THIS ROUTE'S FAILURE.
        //
        // Two false positives were found this way, and the second proved the
        // first fix was too narrow. A port's own hardware column frequently
        // merges its bits all by itself: the ADD007 adder's stacked output LAMPS
        // do it inside an instance (caught by the cell-boundary rule below), and
        // a LEVER BANK in the design's own loose layer does it with no instance
        // anywhere — same wrong verdict, no black box to blame it on.
        //
        // So the question asked is differential: which shorts appear only WITH
        // this bus's cells in place. `pre_shorts` is the same extraction over the
        // same geometry minus this bus's fragment, with its intent nets still
        // declared so the pairs remain comparable. Anything already merged
        // without us is the port's construction, not our route.
        //
        // Deliberately NOT done for OPENS: with the fragment removed every net
        // of this bus is trivially open — that is the whole point of the route —
        // so baselining them would mask exactly the dead lanes this gate exists
        // to catch.
        // Differential short baselining is expensive: it rebuilds the flattened
        // design and extracts every conduction component a second time.  The
        // baseline is only consulted for a short involving THIS bus, so do not
        // pay for it on the overwhelmingly common clean path.  Cell-interior and
        // port-hardware shorts are already exempt and need no baseline either.
        let needs_short_baseline = lvs
            .shorts
            .iter()
            .any(|s| (mine(&s.net_a) || mine(&s.net_b)) && !interior(&[s.at_a, s.at_b]));
        let pre_shorts = if needs_short_baseline {
            self.shorts_without_fragment(name)
        } else {
            Default::default()
        };
        for s in &lvs.shorts {
            if !mine(&s.net_a) && !mine(&s.net_b) {
                continue;
            }
            if interior(&[s.at_a, s.at_b]) {
                continue;
            }
            if pre_shorts.contains(&short_key(&s.net_a, &s.net_b)) {
                continue;
            }
            why.push(format!(
                "nets `{}` and `{}` are SHORTED: they share one conduction component, \
                 witnessed at ({},{},{}) and ({},{},{}) — the lanes would carry each \
                 other's value",
                s.net_a, s.net_b, s.at_a.x, s.at_a.y, s.at_a.z, s.at_b.x, s.at_b.y, s.at_b.z
            ));
        }

        // Structural findings on cells THIS bus laid. Scoped to our own
        // fragment so a pre-existing defect elsewhere (a community cell's
        // interior, another layer's mess) is never blamed on this route.
        let fragment: BTreeSet<P3> = self
            .buses
            .get(name)
            .map(|b| b.fragment.keys().copied().collect())
            .unwrap_or_default();
        let ours = |cells: &[P3]| cells.iter().any(|c| fragment.contains(c));
        for ring in &lvs.cycles {
            if interior(ring) {
                continue; // a register's latch IS a repeater ring, by design
            }
            let cells: Vec<P3> = ring.iter().map(|p| (p.x, p.y, p.z)).collect();
            if ours(&cells) {
                why.push(format!(
                    "the route closes a REPEATER RING through {cells:?} — an accidental latch, \
                     so the bus would hold a value of its own instead of passing one through"
                ));
            }
        }
        let opts = crate::routing::DrcOptions {
            aliases: vec![],
            skip_decay: true,
        };
        // `ws` was built from this exact flattened artifact for LVS above.
        // Reuse it instead of walking the schematic and allocating the same
        // workspace again for DRC.
        for v in crate::routing::drc(&ws, &opts) {
            if self.is_inside_an_instance(&v) {
                continue; // a placed cell's interior is its own business
            }
            if ours(&Self::violation_cells(&v)) {
                why.push(format!("the route violates a design rule: {v:?}"));
            }
        }

        if why.is_empty() {
            return None;
        }
        // Bounded: a bundle that fails wholesale would otherwise produce one
        // line per bit and bury the cause.
        let shown = why.len().min(4);
        let more = why.len() - shown;
        Some(format!(
            "routed geometry does not conduct: {}{}",
            why[..shown].join("; "),
            if more > 0 {
                format!(" (and {more} more)")
            } else {
                String::new()
            }
        ))
    }


    /// Every cell that belongs to a PORT's own hardware: its connection wires,
    /// its levers and its lamps, for declared and instance ports alike.
    ///
    /// A port's hardware routinely merges its own bits — eight levers or eight
    /// lamps stacked on one conducting support column is the normal shape of a
    /// bank — and that merge is a property of the port, not of any route that
    /// lands on it. The design did not author it and cannot change it without
    /// `set_port_mode`, so blaming a bus for it makes `check` permanently dirty
    /// on geometry that simulates correctly.
    pub(super) fn port_hardware_cells(&self) -> BTreeSet<P3> {
        let mut out = BTreeSet::new();
        let mut add = |p: &DesignPort| {
            out.extend(p.wires());
            for b in &p.bits {
                out.extend(b.lever);
                out.extend(b.lamp);
            }
        };
        for p in self.ports.values() {
            add(p);
        }
        if let Ok(ports) = self.instance_ports() {
            for ip in ports {
                if let Some(wires) = &ip.wires {
                    out.extend(wires.iter().copied());
                }
                out.extend(ip.hardware.iter().copied());
            }
        }
        out
    }


    /// The net pairs already merged when this bus's cells are taken away.
    ///
    /// The baseline for [`Design::conduction_reason`]'s short check: the same
    /// extraction over the same geometry with this bus's fragment replaced by
    /// air, its intent nets still declared so the reported pairs stay
    /// comparable. Whatever is merged here was merged by the ports' own
    /// hardware — a lever bank or lamp column on a shared conducting support —
    /// and blaming the route for it rejects perfectly good geometry.
    pub(super) fn shorts_without_fragment(&self, name: &str) -> BTreeSet<(String, String)> {
        let Some(layer) = self.buses.get(name) else {
            return BTreeSet::new();
        };
        let Ok(mut flat) = self.flatten() else {
            return BTreeSet::new();
        };
        for p in layer.fragment.keys() {
            let _ = flat.set_block_from_string(p.0, p.1, p.2, "minecraft:air");
        }
        let ws = crate::routing::workspace_from_schematic(&flat);
        crate::routing::lvs(ws.cells(), &self.intent_nets_for_bus(name))
            .shorts
            .iter()
            .map(|s| short_key(&s.net_a, &s.net_b))
            .collect()
    }


    /// Why this bus's geometry must not be accepted on CLEARANCE grounds.
    ///
    /// The router avoided every OCCUPIED cell correctly and then ran its own
    /// wire alongside a live foreign one. `X02_hex_cross_vertical`: bit 0 was
    /// laid at (7,2,-1)..(9,2,-1), DIAGONALLY adjacent to a hex trunk's live
    /// readout dust at (8,1,0) — one down, one over, which is a conducting dust
    /// diagonal — and bit 0 came out stuck high whenever the trunk carried a
    /// value. The control with the trunk idle passes 12/12, so the geometry was
    /// never the problem; the missing clearance was.
    ///
    /// WHY THIS IS CHECKED HERE AND NOT IN THE SEARCH. Until now
    /// `nucleation_routing::transport::interferes` had exactly ONE caller, the
    /// corridor search in [`crate::design_corridor`]. Straight runs, L corners,
    /// form adapters and level-shift tiles emit geometry without ever asking —
    /// which is why a defect this basic survived: most routes never touch the
    /// one code path that knew the rule. Asking over the finished fragment
    /// covers every emitter at once, including the three that have no search.
    ///
    /// LVS cannot substitute for this. LVS compares INTENT NETS, and the hex
    /// trunk is a fixture with no intent net at all, so a bit merging with it is
    /// not a short between two intents — there is no pair to report. Coupling to
    /// something that was never declared as a net is invisible to it by
    /// construction.
    ///
    /// [`NetClassRule::spacing`] is finally read on the routing path here: it is
    /// EXTRA clearance beyond the mechanism rules, so `spacing = n` additionally
    /// demands `n` cells of empty separation from foreign live redstone (a clock
    /// line asking not to be coupled at all).
    pub(super) fn clearance_reason(&self, name: &str) -> Option<String> {
        let layer = self.buses.get(name)?;
        if layer.fragment.is_empty() {
            return None;
        }
        let extra = layer.rule.as_ref().map_or(0i32, |r| i32::from(r.spacing));
        // Foreign geometry: everything placed EXCEPT this bus's own cells.
        // Instances that own an endpoint are exempt wholesale, matching
        // `halo_exempt`: routing INTO the cell you are wiring to is what a pin
        // is for, and its port dust is supposed to touch ours.
        let endpoints: Vec<String> = layer
            .driver_names()
            .into_iter()
            .chain(layer.sinks.iter().cloned())
            .collect();
        let pin_access = self.halo_exempt(&endpoints);
        let occ = self.occupancy_index();
        let mut ours_cells: BTreeSet<P3> = layer.fragment.keys().copied().collect();
        // THE BUS'S OWN TERMINALS ARE NOT A CLEARANCE VIOLATION. A declared
        // design port sits on hardware in the BASE schematic, so it is owned by
        // the loose layer rather than an instance and `halo_exempt` does not
        // reach it — and the route is supposed to land on that dust and drive
        // that lever. Without this the check rejected essentially every bus in
        // the suite for touching its own port.
        for ep in &endpoints {
            if let Ok(p) = self.resolve_port(ep) {
                ours_cells.extend(p.wires());
                for b in &p.bits {
                    ours_cells.extend(b.lever);
                    ours_cells.extend(b.lamp);
                }
            }
        }
        let view = FragmentView {
            occ: &occ,
            frag: &layer.fragment,
        };
        const OURS: &str = "\0bus-under-test";

        let mut why: Vec<String> = Vec::new();
        for (p, block) in &layer.fragment {
            let ours = crate::routing::transport::Placement {
                mech: crate::routing::transport::mech_of(block),
                cell: crate::routing::Pos::new(p.0, p.1, p.2),
                fwd: crate::routing::transport::fwd_of(block),
                net: OURS,
            };
            for q in clearance_scan(*p, extra) {
                if ours_cells.contains(&q) {
                    continue; // our own geometry is one net by construction
                }
                let Some((fblock, owner)) = occ.cells.get(&q) else {
                    continue;
                };
                let fowner = match owner {
                    Occupant::Loose => "loose block".to_string(),
                    Occupant::Instance(n) => {
                        if pin_access.contains(n) {
                            continue; // the cell this bus terminates on
                        }
                        format!("instance `{n}`")
                    }
                    Occupant::Bus(n) => {
                        if n == name {
                            continue;
                        }
                        format!("bus `{n}`")
                    }
                };
                let theirs = crate::routing::transport::Placement {
                    mech: crate::routing::transport::mech_of(fblock),
                    cell: crate::routing::Pos::new(q.0, q.1, q.2),
                    fwd: crate::routing::transport::fwd_of(fblock),
                    net: &fowner,
                };
                // Only LIVE foreign hardware couples. An inert flank emits
                // nothing and reads nothing; that exemption is the whole point
                // of the mechanism model and must survive.
                if !is_live_mech(theirs.mech) {
                    continue;
                }
                if let Some(rel) = crate::routing::transport::interferes(&theirs, &ours, &view) {
                    why.push(format!(
                        "{fowner} at {q:?} couples to this bus at {p:?}: {rel}"
                    ));
                    continue;
                }
                // EXTRA spacing is a separation demand, not a mechanism
                // relation: at `spacing = n` no foreign live cell may sit
                // within n cells at all, coupling or not.
                if extra > 0 && chebyshev(*p, q) <= extra {
                    why.push(format!(
                        "{fowner} at {q:?} is within the declared spacing of {extra} \
                         cell(s) of this bus at {p:?}"
                    ));
                }
            }
        }
        if why.is_empty() {
            return None;
        }
        why.sort();
        why.dedup();
        let shown = why.len().min(3);
        let more = why.len() - shown;
        Some(format!(
            "routed geometry has insufficient clearance from live redstone: {}{}. \
             Move one of them, or give the bus a lane 2 cells clear (dust one cell \
             apart shorts, and a 1-y diagonal conducts unless the cut cell is solid)",
            why[..shown].join("; "),
            if more > 0 {
                format!(" (and {more} more)")
            } else {
                String::new()
            }
        ))
    }


    /// Drop a bus's realized geometry and record why it failed.
    pub(super) fn set_failed(&mut self, name: &str, reason: String) -> BusState {
        self.touch_bus(name);
        let layer = self.buses.get_mut(name).expect("caller holds the bus");
        layer.fragment.clear();
        layer.runs.clear();
        layer.segments.clear();
        layer.gate_cells.clear();
        layer.state = BusState::Failed(reason.clone());
        BusState::Failed(reason)
    }


    /// Gate a freshly realized route: `Routed` only if the signal actually
    /// arrives AND nothing live is close enough to corrupt it. Otherwise
    /// `Failed` with the electrical reason.
    ///
    /// Clearance is asked FIRST: a bus coupled to a foreign live net is the more
    /// specific diagnosis, and reporting "does not conduct" for geometry whose
    /// real problem is a neighbour would send the user looking in the wrong
    /// place.
    pub(super) fn accept_if_conducting(&mut self, name: &str) -> BusState {
        if let Some(why) = self.clearance_reason(name) {
            return self.set_failed(name, why);
        }
        match self.conduction_reason(name) {
            None => BusState::Routed,
            Some(why) => self.set_failed(name, why),
        }
    }


    /// DRC + LVS + STA/skew over the flattened artifact, plus the per-bus
    /// net-class rules. `clean` requires clean DRC, clean LVS and zero
    /// rule violations; STA numbers are advisory unless a rule bounds
    /// them (`max_len_rt`).
    pub fn check(&self) -> Result<DesignCheck, String> {
        let flat = self.flatten()?;
        let opts = crate::routing::DrcOptions {
            aliases: vec![],
            skip_decay: true,
        };
        let all = crate::routing::drc_schematic(&flat, &opts);
        // A library cell owns the devices behind its keepout. Report their
        // internal DRC findings under `cells`. Only findings involving loose
        // blocks or routed bus fragments gate the design.
        let (violations, cell_violations): (Vec<_>, Vec<_>) = all
            .into_iter()
            .partition(|v| !self.is_inside_an_instance(v));
        let ws = crate::routing::workspace_from_schematic(&flat);
        let lvs = crate::routing::lvs(ws.cells(), &self.intent_nets());
        let (sta_json, rule_violations) = self.sta_and_rules(&flat);
        // The cell boundary applies to LVS too, and here it is not merely
        // noise-reduction: a register's latch IS a repeater ring, so
        // `lvs.cycles` reports every memory cell in the library as an
        // "accidental latch". A ring living entirely inside one placed cell is
        // that cell's verified internal state, not a design error.
        let bodies = self.instance_bodies();
        // A finding nobody could act on is not a gating violation: either it
        // lives inside a placed cell (a verified black box), or its witnesses
        // are a PORT's own hardware — eight levers on one conducting support
        // column merge their bits by construction, whoever wires them.
        let port_hw = self.port_hardware_cells();
        let in_a_cell = |cells: &[crate::routing::Pos]| -> bool {
            !cells.is_empty()
                && cells.iter().all(|q| {
                    let p = (q.x, q.y, q.z);
                    bodies.iter().any(|b| b.contains(&p))
                })
        };
        // Port hardware excuses a SHORT, never an OPEN: an open's witnesses are
        // the terminals themselves, so folding it in there would hide every
        // dead net in the design.
        let interior = |cells: &[crate::routing::Pos]| -> bool {
            in_a_cell(cells)
                || (!cells.is_empty() && cells.iter().all(|q| port_hw.contains(&(q.x, q.y, q.z))))
        };
        let design_cycles = lvs.cycles.iter().filter(|ring| !interior(ring)).count();
        let design_shorts = lvs
            .shorts
            .iter()
            .filter(|s| !interior(&[s.at_a, s.at_b]))
            .count();
        let design_opens = lvs
            .opens
            .iter()
            .filter(|o| !in_a_cell(&o.fragments.concat()))
            .count();
        // A bus reported ROUTED must have built something. Nothing upstream can
        // produce this any more (`realize` refuses an empty plan outright), but
        // it is asserted here too because it is the single worst state to ship:
        // green status, empty layer, and a viewer that trusts the status draws
        // nothing and reports success.
        let empty_routed: Vec<String> = self
            .buses
            .values()
            .filter(|b| b.state == BusState::Routed && b.fragment.is_empty())
            .map(|b| b.name.clone())
            .collect();
        let clean = violations.is_empty()
            && design_opens == 0
            && design_shorts == 0
            && design_cycles == 0
            && rule_violations.is_empty()
            && empty_routed.is_empty();
        let bus_states: Vec<String> = self
            .buses
            .values()
            .map(|b| {
                let state = match &b.state {
                    BusState::Intended => "\"intended\"".to_string(),
                    BusState::Routed => "\"routed\"".to_string(),
                    BusState::Failed(r) => format!("{{\"failed\":{:?}}}", r),
                };
                // Report the VECTOR, not a scalar: five components per bus, so
                // a human can see why a route was chosen and no single
                // dimension can be optimised in isolation again.
                let cost = self.bus_cost(b);
                format!(
                    "{:?}:{{\"state\":{state},\"cost\":{},\"weighted\":{:.1}}}",
                    b.name,
                    cost.to_json(),
                    b.cost.total(&cost)
                )
            })
            .collect();
        let mut rules: Vec<String> = rule_violations.iter().map(|r| format!("{r:?}")).collect();
        for name in &empty_routed {
            rules.push(format!(
                "{:?}",
                format!("bus `{name}` reports ROUTED but built no cells")
            ));
        }
        let json = format!(
            "{{\"clean\":{clean},\"drc\":{},\"cells\":{},\"lvs\":{},\"buses\":{{{}}},\
             \"sta\":{sta_json},\"rules\":[{}]}}",
            crate::routing::violations_json(&violations),
            crate::routing::violations_json(&cell_violations),
            crate::routing::lvs_report_json(&lvs),
            bus_states.join(","),
            rules.join(",")
        );
        Ok(DesignCheck { clean, json })
    }


    /// Whether every cell a DRC violation points at lies inside some placed
    /// instance's own footprint — i.e. the finding is about a library cell's
    /// interior, not about anything this design laid down.
    ///
    /// A violation straddling the boundary (a cell's dust shorting against a
    /// bus, say) is NOT interior: it stays in the gating report, which is
    /// exactly where an integration error belongs.
    pub(super) fn is_inside_an_instance(&self, v: &crate::routing::Violation) -> bool {
        let cells = Self::violation_cells(v);
        if cells.is_empty() {
            return false;
        }
        let bodies = self.instance_bodies();
        cells
            .iter()
            .all(|c| bodies.iter().any(|body| body.contains(c)))
    }


    /// Every placed instance's occupied cells, one set per instance.
    pub(super) fn instance_bodies(&self) -> Vec<BTreeSet<P3>> {
        (0..self.instances.len())
            .map(|i| self.instance_region(i))
            .collect()
    }


    /// The cells a DRC violation implicates.
    pub(super) fn violation_cells(v: &crate::routing::Violation) -> Vec<P3> {
        use crate::routing::Violation as V;
        let p = |q: &crate::routing::Pos| (q.x, q.y, q.z);
        match v {
            V::Short { at_a, at_b, .. } => vec![p(at_a), p(at_b)],
            V::Floating { at, .. } => vec![p(at)],
            V::UnattachedWallTorch { at, anchor } => vec![p(at), p(anchor)],
            V::RepeaterCycle { diodes } => diodes.iter().map(p).collect(),
            V::PowerStarved { at, .. } => vec![p(at)],
        }
    }


    /// Per-bit repeater delay (redstone ticks) of a routed bus, from its
    /// fragment: a repeater at even offset from the canonical level
    /// belongs to that bit's straight run, at odd offset to the bit's dip
    /// station one level down.
    /// MEASURE a realized bus against all five terms. See [`BusCostVector`].
    ///
    /// Coherence is the term that matters and the one that was missing: for each
    /// slice along the route's principal axis, take the cross-section bounding
    /// box of that slice's cells and charge whatever its area exceeds the
    /// CANONICAL form's (a `1 x (2w-1)` column for the 2y stack). A bundle
    /// travelling together scores 0; a gather bar with eight lanes hanging off
    /// it scores enormously, at identical length. Form conversions carry a fixed
    /// charge on top, because a conversion is a structural decision, not a
    /// routing detail.
    pub fn bus_cost(&self, bus: &BusLayer) -> BusCostVector {
        let f = &bus.fragment;
        if f.is_empty() {
            return BusCostVector::default();
        }
        let (width, step) = self
            .resolve_port(&bus.driver)
            .map(|p| (p.width.max(1) as i32, p.step))
            .unwrap_or((1, (0, 2, 0)));
        let delays = self.bus_bit_delays(bus);
        let (delay_rt, skew_rt) = match (delays.iter().max(), delays.iter().min()) {
            (Some(hi), Some(lo)) => (*hi as u32, (hi - lo) as u32),
            _ => (0, 0),
        };

        // Principal axis: the one the route spans furthest.
        let (mut lo, mut hi) = (
            (i32::MAX, i32::MAX, i32::MAX),
            (i32::MIN, i32::MIN, i32::MIN),
        );
        for p in f.keys() {
            lo = (lo.0.min(p.0), lo.1.min(p.1), lo.2.min(p.2));
            hi = (hi.0.max(p.0), hi.1.max(p.1), hi.2.max(p.2));
        }
        let along_x = (hi.0 - lo.0) >= (hi.2 - lo.2);
        // The canonical bundle's cross-section, derived from the PORT'S OWN
        // FORM rather than assumed. A 2y stack is one column `2w` tall
        // (dust + support per bit); a row at pitch `p` is `p*(w-1)+1` wide and 2
        // tall. Assuming the stack charged every row-form bundle for merely
        // being a row — the baseline has to be the form the bits are actually
        // in, or the metric penalises shape instead of DISPERSION.
        let pitch = step.0.abs().max(step.1.abs()).max(step.2.abs()).max(1);
        let canonical = if step.1 != 0 {
            (pitch * width) as u32
        } else {
            (2 * (pitch * (width - 1) + 1)) as u32
        };
        let mut coherence = 0u32;
        type Span = (i32, i32);
        let mut slices: BTreeMap<i32, (Span, Span)> = BTreeMap::new();
        for p in f.keys() {
            let (key, a, b) = if along_x {
                (p.0, p.1, p.2)
            } else {
                (p.2, p.1, p.0)
            };
            let e = slices.entry(key).or_insert(((a, b), (a, b)));
            e.0 = (e.0 .0.min(a), e.0 .1.min(b));
            e.1 = (e.1 .0.max(a), e.1 .1.max(b));
        }
        for (_, (slo, shi)) in slices {
            let area = ((shi.0 - slo.0 + 1) * (shi.1 - slo.1 + 1)) as u32;
            coherence += area.saturating_sub(canonical);
        }
        // A form conversion is a STRUCTURAL decision; charge it as such.
        let conversions = bus
            .segments
            .iter()
            .filter(|s| matches!(s.kind, SegmentKind::Adapter(_)))
            .count() as u32;
        coherence += conversions * 64;

        // Footprint: occupied volume plus a one-cell clearance shell, which is
        // what the route actually denies to its neighbours.
        let mut shell: BTreeSet<P3> = BTreeSet::new();
        for p in f.keys() {
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        shell.insert((p.0 + dx, p.1 + dy, p.2 + dz));
                    }
                }
            }
        }
        BusCostVector {
            length: f.len() as u32,
            delay_rt,
            skew_rt,
            coherence,
            footprint: shell.len() as u32,
        }
    }


    /// Repeater delay charged to each bit, in bit order.
    ///
    /// A bit is identified by PROJECTING the repeater onto the driving port's
    /// own bit axis — [`DesignPort::step`] — not by its height. Keying off `y`
    /// is only correct for the canonical 2y stack; a bundle laid out as a flat
    /// row steps in `z`, so every one of its repeaters has `y == y0`, all the
    /// delay lands on bit 0, and the bus reports a large phantom skew for a
    /// bundle whose true skew is zero.
    ///
    /// The projection reproduces the old arithmetic exactly on a 2y stack
    /// (a repeater on a support level rounds up to the bit above it, which is
    /// the bit it refreshes) and is correct for every other bundle geometry.
    pub fn bus_bit_delays(&self, bus: &BusLayer) -> Vec<u64> {
        let Ok(driver) = self.resolve_port(&bus.driver) else {
            return Vec::new();
        };
        let width = driver.width as usize;
        let mut per = vec![0u64; width];
        let s = driver.step;
        let norm = (s.0 * s.0 + s.1 * s.1 + s.2 * s.2) as i64;
        if norm == 0 {
            // A degenerate or single-bit port: every repeater serves bit 0.
            for (_, b) in bus.fragment.iter().filter(|(_, b)| rblocks::is_repeater(b)) {
                if let Some(slot) = per.first_mut() {
                    *slot += rblocks::repeater_delay(b) as u64;
                }
            }
            return per;
        }
        let a = driver.anchor;
        for (p, b) in &bus.fragment {
            if !rblocks::is_repeater(b) {
                continue;
            }
            let d = (p.0 - a.0, p.1 - a.1, p.2 - a.2);
            let dot = (d.0 * s.0 + d.1 * s.1 + d.2 * s.2) as i64;
            // Nearest bit, halves rounding up, in integer arithmetic.
            let bit = (2 * dot + norm).div_euclid(2 * norm);
            if bit >= 0 && (bit as usize) < width {
                per[bit as usize] += rblocks::repeater_delay(b) as u64;
            }
        }
        per
    }


    /// Per-bus skew as JSON: `{"per_bit_rt": [...], "skew_rt", "max_rt"}`.
    pub fn bus_skew_json(&self, name: &str) -> Option<String> {
        let bus = self.buses.get(name)?;
        let per = self.bus_bit_delays(bus);
        let max = per.iter().max().copied().unwrap_or(0);
        let min = per.iter().min().copied().unwrap_or(0);
        Some(format!(
            "{{\"per_bit_rt\":{:?},\"skew_rt\":{},\"max_rt\":{max}}}",
            per,
            max - min
        ))
    }


    /// STA over the design (buses as nets, drivers as sources, repeaters
    /// charged per net by the existing sta machinery) plus per-bus skew
    /// and the net-class rule violations.
    pub(super) fn sta_and_rules(&self, flat: &UniversalSchematic) -> (String, Vec<String>) {
        use crate::routing::Pos;
        let mut ws = crate::routing::workspace_from_schematic(flat);
        let mut sinks_of: BTreeSet<String> = BTreeSet::new();
        let mut net_gates: Vec<crate::routing::sta::Gate> = Vec::new();
        let mut bus_json: Vec<String> = Vec::new();
        let mut rules: Vec<String> = Vec::new();
        for bus in self.buses.values() {
            if bus.state != BusState::Routed {
                continue;
            }
            // Label the fragment with the driving signal so the sta
            // machinery attributes the bus's repeaters to its net.
            for p in bus.fragment.keys() {
                ws.set_label(Pos::new(p.0, p.1, p.2), &bus.driver);
            }
            for s in &bus.sinks {
                sinks_of.insert(s.clone());
                net_gates.push(crate::routing::sta::Gate {
                    out: s.clone(),
                    ins: bus.driver_names(),
                    delay_rt: 0,
                });
            }
            let per = self.bus_bit_delays(bus);
            let max = per.iter().max().copied().unwrap_or(0);
            let min = per.iter().min().copied().unwrap_or(0);
            let skew = max - min;
            let mut len_ok = true;
            if let Some(rule) = &bus.rule {
                if let Some(limit) = rule.max_len_rt {
                    if max > limit as u64 {
                        len_ok = false;
                        rules.push(format!(
                            "bus `{}`: max bit delay {max}rt exceeds max_len_rt {limit}rt",
                            bus.name
                        ));
                    }
                }
                if let Some((lo, hi)) = rule.y_band {
                    if let Some(p) = bus.fragment.keys().find(|p| p.1 < lo || p.1 > hi) {
                        rules.push(format!(
                            "bus `{}`: cell {:?} outside y_band {lo}..={hi}",
                            bus.name, p
                        ));
                    }
                }
            }
            bus_json.push(format!(
                "{:?}:{{\"per_bit_rt\":{:?},\"skew_rt\":{skew},\"max_rt\":{max},\"len_ok\":{len_ok}}}",
                bus.name, per
            ));
        }
        let inputs: Vec<String> = self
            .buses
            .values()
            .filter(|b| b.state == BusState::Routed)
            .flat_map(|b| b.driver_names())
            .filter(|d| !sinks_of.contains(d))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let core = if net_gates.is_empty() {
            "{\"arrival_rt\":{},\"critical\":[]}".to_string()
        } else {
            match crate::routing::sta::sta(&ws, &inputs, &net_gates) {
                Ok(rep) => {
                    let arr: Vec<String> = rep
                        .arrival_rt
                        .iter()
                        .map(|(k, v)| format!("{k:?}:{v}"))
                        .collect();
                    let crit: Vec<String> = rep.critical.iter().map(|s| format!("{s:?}")).collect();
                    format!(
                        "{{\"arrival_rt\":{{{}}},\"critical\":[{}]}}",
                        arr.join(","),
                        crit.join(",")
                    )
                }
                Err(e) => format!("{{\"error\":{:?}}}", format!("{e:?}")),
            }
        };
        let json = format!("{{\"design\":{core},\"buses\":{{{}}}}}", bus_json.join(","));
        (json, rules)
    }


    /// Settle the flattened artifact in the vanilla-accurate tick engine,
    /// write every settled state back, stamp `InitialState::Baked` into the
    /// embedded contract and return the baked artifact — the cell deploys
    /// trusting its saved states.
    #[cfg(all(feature = "simulation", feature = "bridge", feature = "mc-tick"))]
    pub fn bake(&self, budget: u32) -> Result<UniversalSchematic, String> {
        use crate::io_contract::InitialState;
        use crate::simulation::typed_executor::BackendCircuitExecutor;

        let mut flat = self.flatten()?;
        let mut contract = flat
            .embedded_cell_contract()?
            .ok_or("flatten() embeds a contract; none found")?;
        let extra = executor_extra_states();
        let extra_refs: Vec<&str> = extra.iter().map(String::as_str).collect();
        let mut cell = BackendCircuitExecutor::for_cell(flat.clone(), &contract, &extra_refs)?;
        cell.settle(budget);
        cell.bake_to(&mut flat)?;

        let mut port_values = std::collections::BTreeMap::new();
        let output_names: Vec<String> = contract.io.outputs.keys().cloned().collect();
        for name in output_names {
            if let Ok(v) = cell.read_output(&name) {
                port_values.insert(name, value_to_u64(&v));
            }
        }
        contract.physical.initial_state = InitialState::Baked { port_values };
        flat.set_cell_contract(&contract)?;
        Ok(flat)
    }


    /// Flatten and save the artifact as `.schem` bytes (the flat-artifact
    /// serialization tier; the embedded contract rides along).
    /// The flattened artifact as a SINGLE-REGION composite.
    ///
    /// `.schem` has no layer concept, and a layered schematic pushed through
    /// the region merge loses every named-layer cell that the loose layer's
    /// bounding box shadows — the merge mirrors [`UniversalSchematic::get_block`],
    /// which answers from the default region first whenever a coordinate falls
    /// inside its (dense) bounds, so a bus fragment threading the endpoint
    /// hardware's own bounding box reads back as air. Compositing the layers
    /// explicitly, topmost non-air wins, keeps the artifact whole. Layers are
    /// disjoint by construction (the planner refuses collisions), so the
    /// union is unambiguous.
    pub fn flatten_composite(&self) -> Result<UniversalSchematic, String> {
        let layered = self.flatten()?;
        let mut flat = UniversalSchematic::new(self.name.clone());
        for (pos, state) in layered.iter_blocks() {
            if state.name == "minecraft:air" {
                continue;
            }
            let s = state.to_string();
            flat.set_block_from_string(pos.x, pos.y, pos.z, &s)
                .map_err(|e| format!("composite: {s} at {:?}: {e}", (pos.x, pos.y, pos.z)))?;
        }
        flat.metadata = layered.metadata.clone();
        flat.metadata.name = Some(self.name.clone());
        Ok(flat)
    }


    pub fn to_schem_bytes(&self) -> Result<Vec<u8>, String> {
        let flat = self.flatten_composite()?;
        crate::formats::schematic::to_schematic(&flat).map_err(|e| e.to_string())
    }


    /// Flatten and save to a file.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn save(&self, path: &str) -> Result<(), String> {
        std::fs::write(path, self.to_schem_bytes()?).map_err(|e| e.to_string())
    }

}

/// The block states a design's endpoints and routes can visit at runtime —
/// interned up front so late-placed cells never sit inert in the tick
/// engine. Delegates to the executor backend's standard list.
#[cfg(feature = "simulation")]
pub fn executor_extra_states() -> Vec<String> {
    crate::simulation::typed_executor::standard_io_extra_states()
}

#[cfg(all(feature = "simulation", feature = "bridge", feature = "mc-tick"))]
fn value_to_u64(v: &crate::io_contract::Value) -> u64 {
    use crate::io_contract::Value;
    match v {
        Value::Bool(b) => *b as u64,
        Value::U32(x) => *x as u64,
        Value::U64(x) => *x,
        Value::I32(x) => *x as u64,
        Value::I64(x) => *x as u64,
        _ => 0,
    }
}


