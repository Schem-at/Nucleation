use super::types::{
    add, cell_bounds, scale, transform_pos, transform_state, AROUND, BitHardware, BusState,
    CellDef, DesignPort, Instance, InstancePort, MoveReport, PortMode, PortModeChange,
    PortModeReport, PortOverride, RemoveReport, P3,
};
use super::Design;
use crate::io_contract::{CellContract, IoType, PortDirection};
use crate::routing::engine::blocks as rblocks;
use crate::UniversalSchematic;
use std::collections::{BTreeMap, BTreeSet};

impl Design {
    /// Register a cell in the design's library. The contract is resolved
    /// from the schematic itself (embedded metadata first, Insign signs as
    /// fallback); registration fails loudly when no source defines one.
    /// Returns resolution warnings (source conflicts).
    pub fn add_cell(
        &mut self,
        name: impl Into<String>,
        schematic: UniversalSchematic,
    ) -> Result<Vec<String>, String> {
        let name = name.into();
        let (contract, warnings) = schematic
            .resolve_cell_contract()?
            .ok_or_else(|| format!("cell `{name}`: no contract (embedded metadata or Insign)"))?;
        self.cells.insert(
            name,
            CellDef {
                schematic,
                contract,
            },
        );
        Ok(warnings)
    }


    /// Register a cell with an explicitly provided contract (the explicit
    /// API wins over every embedded source).
    pub fn add_cell_with_contract(
        &mut self,
        name: impl Into<String>,
        schematic: UniversalSchematic,
        contract: CellContract,
    ) {
        self.cells.insert(
            name.into(),
            CellDef {
                schematic,
                contract,
            },
        );
    }


    /// Place an instance layer referencing a library cell. `rot_y` is in
    /// degrees, a multiple of 90, applied about the cell's min corner
    /// before translating to `at`. Two instances may reference one cell.
    pub fn place(
        &mut self,
        name: impl Into<String>,
        cell: &str,
        at: P3,
        rot_y: i32,
    ) -> Result<(), String> {
        let name = name.into();
        if !self.cells.contains_key(cell) {
            return Err(format!("unknown cell `{cell}`"));
        }
        if rot_y.rem_euclid(90) != 0 {
            return Err(format!("rot_y must be a multiple of 90, got {rot_y}"));
        }
        if self.instances.iter().any(|i| i.name == name) {
            return Err(format!("instance `{name}` already exists"));
        }
        self.instances.push(Instance {
            name,
            cell: cell.to_string(),
            at,
            rot_y: rot_y.rem_euclid(360),
            port_modes: BTreeMap::new(),
        });
        Ok(())
    }


    /// The mode a port currently presents in ([`PortMode::Executor`] unless it
    /// has been switched).
    pub fn port_mode(&self, instance: &str, port: &str) -> PortMode {
        self.instances
            .iter()
            .find(|i| i.name == instance)
            .and_then(|i| i.port_modes.get(port))
            .map(|o| o.mode)
            .unwrap_or(PortMode::Executor)
    }


    /// Switch a port between executor hardware and a routable dust input.
    ///
    /// This is the composability switch: community cells name LEVERS for their
    /// inputs, and nothing in redstone drives a lever, so `add.sum -> bcd.bin`
    /// is impossible until `bin` is in [`PortMode::Bus`]. The conversion is a
    /// reversible per-instance patch (see [`crate::design_promote`]) — the cell
    /// library is untouched, so switching back restores the original blocks
    /// byte-exactly.
    ///
    /// Buses attached to the port are RIPPED (their endpoint physically stops
    /// existing) and named in the report; every other affected bus is
    /// co-rerouted exactly as for a drag, so a toggle never leaves stale
    /// geometry.
    pub fn set_port_mode(
        &mut self,
        instance: &str,
        port: &str,
        mode: PortMode,
    ) -> Result<PortModeReport, String> {
        let idx = self
            .instances
            .iter()
            .position(|i| i.name == instance)
            .ok_or_else(|| format!("unknown instance `{instance}`"))?;
        if self.port_mode(instance, port) == mode {
            return Ok(PortModeReport {
                port: format!("{instance}.{port}"),
                mode,
                changed: Vec::new(),
                removed_buses: Vec::new(),
                moves: MoveReport::default(),
                patch_json: self.instances[idx]
                    .port_modes
                    .get(port)
                    .map(|o| o.patch.to_json())
                    .unwrap_or_else(|| "null".to_string()),
                note: format!("`{instance}.{port}` is already in {} mode", mode.as_str()),
            });
        }
        let rev0 = self.layer_revision();
        // Plan the patch once and remember it, so toggling is symmetric.
        if !self.instances[idx].port_modes.contains_key(port) {
            let patch = self.plan_port_patch(instance, port)?;
            self.instances[idx].port_modes.insert(
                port.to_string(),
                PortOverride {
                    mode: PortMode::Executor,
                    patch,
                },
            );
        }
        // Buses that terminate on this port lose their endpoint geometry.
        let full = format!("{instance}.{port}");
        let doomed: Vec<String> = self
            .buses
            .values()
            .filter(|b| {
                b.driver_names()
                    .iter()
                    .chain(b.sinks.iter())
                    .any(|p| *p == full)
            })
            .map(|b| b.name.clone())
            .collect();
        for b in &doomed {
            self.touch_bus(b);
            self.buses.remove(b);
        }
        // Everything that touched the instance's space is re-attempted.
        let old_region = self.instance_region(idx);
        self.instances[idx]
            .port_modes
            .get_mut(port)
            .expect("just inserted")
            .mode = mode;
        let new_region = self.instance_region(idx);
        let mut affected: BTreeSet<String> = BTreeSet::new();
        for bus in self.buses.values() {
            match &bus.state {
                BusState::Routed
                    if bus
                        .fragment
                        .keys()
                        .any(|p| old_region.contains(p) || new_region.contains(p)) =>
                {
                    affected.insert(bus.name.clone());
                }
                BusState::Failed(_) => {
                    affected.insert(bus.name.clone());
                }
                _ => {}
            }
        }
        let moves = self.co_reroute(affected, rev0);
        let over = self.instances[idx].port_modes[port].clone();
        let inst = &self.instances[idx];
        let cell = &self.cells[&inst.cell];
        let bbox = cell_bounds(&cell.schematic);
        let map = |p: P3| transform_pos(p, bbox.min, bbox.max, inst.rot_y, inst.at);
        let mut changed = Vec::new();
        for (p, want) in &over.patch.writes {
            let before = over.patch.saved.get(p).and_then(|o| o.clone());
            let (from, to) = match mode {
                PortMode::Bus => (before, want.clone()),
                PortMode::Executor => (want.clone(), before),
            };
            changed.push(PortModeChange {
                at: map(*p),
                from,
                to,
            });
        }
        let note = match mode {
            PortMode::Bus => format!(
                "`{full}` is now a BUS input: {} — bit 0 lands on dust at {:?}",
                over.patch.note,
                over.patch
                    .wires
                    .first()
                    .map(|w| map(*w))
                    .unwrap_or((0, 0, 0))
            ),
            PortMode::Executor => format!(
                "`{full}` is back to EXECUTOR hardware: {} cell(s) restored exactly as shipped",
                over.patch.writes.len()
            ),
        };
        Ok(PortModeReport {
            port: full,
            mode,
            changed,
            removed_buses: doomed,
            moves,
            patch_json: over.patch.to_json(),
            note,
        })
    }


    /// Promote `endpoint` if — and only if — that is what stands between it and
    /// terminating a bus. Returns the note to report, or `None` to leave the
    /// endpoint (and its own error message) exactly as it was.
    ///
    /// Deliberately conservative: it promotes ONLY when the port does not
    /// currently resolve, is still in [`PortMode::Executor`], and promoting
    /// actually makes it resolve. Anything else — a width mismatch, an unknown
    /// port, a ceiling lever that cannot be promoted at all — is left for the
    /// caller's own error path, so auto-promotion can never mask a different
    /// problem or half-apply a patch. A promotion that does not help is rolled
    /// back to `Executor`.
    pub(super) fn auto_promote_endpoint(&mut self, endpoint: &str) -> Option<String> {
        if self.resolve_port(endpoint).is_ok() {
            return None;
        }
        let (inst, port) = endpoint.split_once('.')?;
        if self.port_mode(inst, port) != PortMode::Executor {
            return None;
        }
        let (inst, port) = (inst.to_string(), port.to_string());
        // Refuse to touch anything unless the patch plans cleanly first.
        self.plan_port_patch(&inst, &port).ok()?;
        let report = self.set_port_mode(&inst, &port, PortMode::Bus).ok()?;
        if self.resolve_port(endpoint).is_err() {
            // Promotion was not the blocker. Put the hardware back.
            let _ = self.set_port_mode(&inst, &port, PortMode::Executor);
            return None;
        }
        Some(format!("auto-promoted `{endpoint}`: {}", report.note))
    }


    /// [`Design::set_port_mode`] to [`PortMode::Bus`] — the "promote this
    /// lever input to something a bus can land on" verb.
    pub fn promote_input(&mut self, instance: &str, port: &str) -> Result<PortModeReport, String> {
        self.set_port_mode(instance, port, PortMode::Bus)
    }


    /// [`Design::set_port_mode`] to [`PortMode::Bus`] for an OUTPUT port: a
    /// dust tap on its lamps, so a bus can pick the value up. The lamps stay,
    /// so the port remains readable through the typed executor too.
    pub fn promote_output(&mut self, instance: &str, port: &str) -> Result<PortModeReport, String> {
        self.set_port_mode(instance, port, PortMode::Bus)
    }


    /// Plan (but do not apply) the Bus-mode patch for a port. Useful for a UI
    /// that wants to describe the change before the user commits to it.
    pub fn plan_port_patch(
        &self,
        instance: &str,
        port: &str,
    ) -> Result<crate::design_promote::PortPatch, String> {
        let inst = self
            .instances
            .iter()
            .find(|i| i.name == instance)
            .ok_or_else(|| format!("unknown instance `{instance}`"))?;
        let cell = &self.cells[&inst.cell];
        let (dirn, mapping) = if let Some(m) = cell.contract.io.inputs.get(port) {
            (PortDirection::Input, m)
        } else if let Some(m) = cell.contract.io.outputs.get(port) {
            (PortDirection::Output, m)
        } else {
            let have: Vec<&str> = cell
                .contract
                .io
                .inputs
                .keys()
                .chain(cell.contract.io.outputs.keys())
                .map(String::as_str)
                .collect();
            return Err(format!(
                "instance `{instance}` (cell `{}`) has no port `{port}` (has: {})",
                inst.cell,
                have.join(", ")
            ));
        };
        match dirn {
            PortDirection::Input => {
                crate::design_promote::plan_input(&cell.schematic, &mapping.positions)
            }
            PortDirection::Output => {
                crate::design_promote::plan_output(&cell.schematic, &mapping.positions)
            }
        }
        .map_err(|e| format!("cannot promote `{instance}.{port}`: {e}"))
    }


    /// Every port's mode as JSON, for a UI:
    /// `[{"name":"u0.bin","mode":"bus","patch":{..}}, ..]`
    pub fn port_modes_json(&self) -> String {
        let mut items = Vec::new();
        for inst in &self.instances {
            for (port, over) in &inst.port_modes {
                items.push(format!(
                    "{{\"name\":{:?},\"mode\":{:?},\"patch\":{}}}",
                    format!("{}.{}", inst.name, port),
                    over.mode.as_str(),
                    over.patch.to_json()
                ));
            }
        }
        format!("[{}]", items.join(","))
    }


    /// Bus-mode patches in effect for an instance.
    pub(super) fn active_patches<'a>(&self, inst: &'a Instance) -> Vec<&'a crate::design_promote::PortPatch> {
        inst.port_modes
            .values()
            .filter(|o| o.mode == PortMode::Bus)
            .map(|o| &o.patch)
            .collect()
    }


    /// The CELL-LOCAL blocks an instance contributes, with its Bus-mode port
    /// patches applied. This is the one place that knows a placed cell is the
    /// library body PLUS its promotions — every occupancy, flatten and scan
    /// path goes through it, so a promoted lever can never be half-visible.
    pub(super) fn instance_local_blocks(&self, inst: &Instance) -> Vec<(P3, crate::BlockState)> {
        let cell = &self.cells[&inst.cell];
        let patches = self.active_patches(inst);
        if patches.is_empty() {
            return cell
                .schematic
                .iter_blocks()
                .map(|(bp, bs)| ((bp.x, bp.y, bp.z), bs.clone()))
                .collect();
        }
        let mut overlay: BTreeMap<P3, Option<String>> = BTreeMap::new();
        for pa in &patches {
            for (p, b) in &pa.writes {
                overlay.insert(*p, b.clone());
            }
        }
        let mut out = Vec::new();
        for (bp, bs) in cell.schematic.iter_blocks() {
            let p = (bp.x, bp.y, bp.z);
            match overlay.remove(&p) {
                Some(Some(b)) => {
                    if let Ok(st) = crate::BlockState::from_block_string(&b) {
                        out.push((p, st));
                    }
                }
                Some(None) => {}
                None => out.push((p, bs.clone())),
            }
        }
        for (p, b) in overlay {
            if let Some(b) = b {
                if let Ok(st) = crate::BlockState::from_block_string(&b) {
                    out.push((p, st));
                }
            }
        }
        out
    }


    /// The transformed contract an instance exposes: port cells and step
    /// vectors mapped through the instance transform; types, delays and
    /// bit order unchanged.
    pub fn instance_contract(&self, name: &str) -> Result<CellContract, String> {
        let inst = self
            .instances
            .iter()
            .find(|i| i.name == name)
            .ok_or_else(|| format!("unknown instance `{name}`"))?;
        let cell = &self.cells[&inst.cell];
        let bbox = cell_bounds(&cell.schematic);
        let mut contract = cell.contract.clone();
        // A port in Bus mode presents its promoted CONNECTION CELLS, not the
        // executor hardware it replaced.
        for (port, over) in &inst.port_modes {
            if over.mode != PortMode::Bus {
                continue;
            }
            if let Some(m) = contract.io.inputs.get_mut(port) {
                m.positions = over.patch.wires.clone();
            } else if let Some(m) = contract.io.outputs.get_mut(port) {
                m.positions = over.patch.wires.clone();
            }
        }
        let map = |p: P3| transform_pos(p, bbox.min, bbox.max, inst.rot_y, inst.at);
        for mapping in contract
            .io
            .inputs
            .values_mut()
            .chain(contract.io.outputs.values_mut())
        {
            for p in mapping.positions.iter_mut() {
                *p = map(*p);
            }
        }
        for bus in contract.io.buses.values_mut() {
            bus.bit0 = map(bus.bit0);
        }
        for keepout in contract.physical.keepouts.iter_mut() {
            let a = map(keepout.min);
            let b = map(keepout.max);
            keepout.min = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
            keepout.max = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
        }
        Ok(contract)
    }


    /// Remove an instance layer. Buses that terminate on one of its ports
    /// lose their endpoint and are DELETED (named in the report); buses that
    /// merely ran through its footprint or halo are ripped and co-rerouted,
    /// as for a drag.
    pub fn remove_instance(&mut self, name: &str) -> Result<RemoveReport, String> {
        let idx = self
            .instances
            .iter()
            .position(|i| i.name == name)
            .ok_or_else(|| format!("unknown instance `{name}`"))?;
        let rev0 = self.layer_revision();
        let region = self.instance_region(idx);
        let prefix = format!("{name}.");

        // Buses whose declaration names a port of this instance cannot
        // survive it.
        let doomed: Vec<String> = self
            .buses
            .values()
            .filter(|b| {
                b.driver_names()
                    .iter()
                    .chain(b.sinks.iter())
                    .any(|p| p.starts_with(&prefix))
            })
            .map(|b| b.name.clone())
            .collect();
        // Buses to re-attempt: anything that touched the vacated space, plus
        // every already-FAILED bus (the removal may have unblocked it).
        let mut affected: BTreeSet<String> = BTreeSet::new();
        for bus in self.buses.values() {
            if doomed.contains(&bus.name) {
                continue;
            }
            match &bus.state {
                BusState::Routed if bus.fragment.keys().any(|p| region.contains(p)) => {
                    affected.insert(bus.name.clone());
                }
                BusState::Failed(_) => {
                    affected.insert(bus.name.clone());
                }
                _ => {}
            }
        }
        for b in &doomed {
            self.touch_bus(b);
            self.buses.remove(b);
        }
        self.instances.remove(idx);
        let moves = self.co_reroute(affected, rev0);
        Ok(RemoveReport {
            removed_buses: doomed,
            moves,
        })
    }


    /// Every routing endpoint the placed instances expose, in
    /// `{instance}.{port}` name order. Ports that cannot terminate a bus
    /// are included with `blocked` set, so a UI can list them and say why.
    pub fn instance_ports(&self) -> Result<Vec<InstancePort>, String> {
        let overlay = self.instance_blocks();
        let mut out = Vec::new();
        let names: Vec<String> = self.instances.iter().map(|i| i.name.clone()).collect();
        for inst in &names {
            let contract = self.instance_contract(inst)?;
            for (dirn, mappings) in [
                (PortDirection::Input, &contract.io.inputs),
                (PortDirection::Output, &contract.io.outputs),
            ] {
                for (pname, mapping) in mappings {
                    out.push(self.derive_instance_port(
                        inst,
                        pname,
                        dirn,
                        mapping.io_type.clone(),
                        mapping.positions.clone(),
                        &overlay,
                    ));
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }


    /// [`Design::instance_ports`] as a JSON array.
    pub fn instance_ports_json(&self) -> Result<String, String> {
        let items: Vec<String> = self.instance_ports()?.iter().map(|p| p.to_json()).collect();
        Ok(format!("[{}]", items.join(",")))
    }


    fn derive_instance_port(
        &self,
        instance: &str,
        port: &str,
        cell_direction: PortDirection,
        ty: IoType,
        hardware: Vec<P3>,
        overlay: &BTreeMap<P3, String>,
    ) -> InstancePort {
        let name = format!("{instance}.{port}");
        let width = hardware.len().min(u8::MAX as usize) as u8;
        let mut wires = Vec::with_capacity(hardware.len());
        let mut blocked = None;
        let mut step = None;
        for (k, hp) in hardware.iter().enumerate() {
            match self.dust_tap(*hp, overlay) {
                Some(w) => wires.push(w),
                None => {
                    // Actionable, because there IS an action: this is exactly
                    // what `set_port_mode(.., PortMode::Bus)` exists for.
                    blocked = Some(format!(
                        "bit {k}: no dust connection cell at or beside {:?} (holds `{}`) — this \
                         port is executor-only hardware and cannot terminate a bus. PROMOTE it \
                         (switch the port to Bus mode) to swap the hardware for a dust input; the \
                         switch is reversible",
                        hp,
                        self.block_at(*hp, overlay)
                            .unwrap_or_else(|| "air".to_string())
                    ));
                    break;
                }
            }
        }
        if blocked.is_none() {
            if wires.is_empty() {
                blocked = Some("port declares no positions".to_string());
            } else if wires.len() == 1 {
                // A 1-bit port has no measurable pitch: adopt the canonical
                // vertical bus form so bools are routable.
                step = Some((0, 2, 0));
            } else {
                let s = (
                    wires[1].0 - wires[0].0,
                    wires[1].1 - wires[0].1,
                    wires[1].2 - wires[0].2,
                );
                if s == (0, 0, 0) {
                    blocked = Some("connection cells collapse onto one cell".to_string());
                } else if !wires
                    .windows(2)
                    .all(|w| (w[1].0 - w[0].0, w[1].1 - w[0].1, w[1].2 - w[0].2) == s)
                {
                    blocked = Some(format!(
                        "connection cells {wires:?} do not lie on a uniform step"
                    ));
                } else {
                    step = Some(s);
                }
            }
        }
        InstancePort {
            name,
            instance: instance.to_string(),
            port: port.to_string(),
            cell_direction,
            ty,
            width,
            hardware,
            wires: blocked.is_none().then_some(wires),
            step,
            blocked,
        }
    }


    /// Resolve a routing endpoint name: a declared design port, or an
    /// instance port `{instance}.{port}` derived from the instance's
    /// transformed contract.
    ///
    /// The returned [`DesignPort::direction`] is DESIGN-facing — which way
    /// signal flows in the fabric — so a cell OUTPUT resolves to
    /// `PortDirection::Input` (it drives buses) and a cell INPUT resolves to
    /// `PortDirection::Output` (it receives them).
    pub fn resolve_port(&self, name: &str) -> Result<DesignPort, String> {
        if let Some(p) = self.ports.get(name) {
            return Ok(p.clone());
        }
        let Some((inst, port)) = name.split_once('.') else {
            return Err(format!("unknown port `{name}`"));
        };
        if !self.instances.iter().any(|i| i.name == inst) {
            return Err(format!(
                "unknown port `{name}`: nothing declared under that name and no instance `{inst}`"
            ));
        }
        let ports = self.instance_ports()?;
        let ip = ports.iter().find(|p| p.name == name).ok_or_else(|| {
            let have: Vec<&str> = ports
                .iter()
                .filter(|p| p.instance == inst)
                .map(|p| p.port.as_str())
                .collect();
            format!(
                "instance `{inst}` has no contract port `{port}` (has: {})",
                have.join(", ")
            )
        })?;
        if let Some(why) = &ip.blocked {
            return Err(format!(
                "instance port `{name}` cannot terminate a bus: {why}"
            ));
        }
        let wires = ip.wires.clone().expect("a routable port has wires");
        let overlay = self.instance_blocks();
        let bits = wires
            .iter()
            .map(|w| self.scan_bit_with(*w, &overlay))
            .collect();
        Ok(DesignPort {
            name: name.to_string(),
            anchor: wires[0],
            step: ip.step.expect("a routable port has a step"),
            width: ip.width,
            ty: ip.ty.clone(),
            direction: match ip.cell_direction {
                PortDirection::Output => PortDirection::Input,
                PortDirection::Input => PortDirection::Output,
            },
            bits,
        })
    }


    /// Declare a typed port over existing hardware: anchor = bit-0
    /// connection cell, `step` to the next bit, `width` bits of `ty`.
    /// The hardware is scanned (lever ⇒ drivable, lamp ⇒ readable, dust ⇒
    /// connectable) and validated loudly: every connection cell must hold
    /// dust; a declared input must be drivable on every bit; a declared
    /// output readable on every bit.
    pub fn declare_port(
        &mut self,
        name: impl Into<String>,
        anchor: P3,
        step: P3,
        width: u8,
        ty: IoType,
        direction: PortDirection,
    ) -> Result<&DesignPort, String> {
        let name = name.into();
        if self.ports.contains_key(&name) {
            return Err(format!("port `{name}` already declared"));
        }
        if width == 0 {
            return Err(format!("port `{name}`: width must be at least 1"));
        }
        if step == (0, 0, 0) {
            return Err(format!("port `{name}`: step must be non-zero"));
        }
        if ty.bit_count() != width as usize {
            return Err(format!(
                "port `{name}`: width {} does not match type bit count {}",
                width,
                ty.bit_count()
            ));
        }
        // Instance bodies count as hardware: a design port may be declared
        // over a placed cell's dust, not only over loose blocks.
        let overlay = self.instance_blocks();
        let mut bits = Vec::with_capacity(width as usize);
        for k in 0..width {
            let cell = add(anchor, scale(step, k as i32));
            let hw = self.scan_bit_with(cell, &overlay);
            if !hw.connectable {
                return Err(format!(
                    "port `{name}` bit {k}: connection cell {:?} holds `{}`, not dust",
                    cell,
                    self.block_at(cell, &overlay).unwrap_or_default()
                ));
            }
            match direction {
                PortDirection::Input if hw.lever.is_none() => {
                    return Err(format!(
                        "port `{name}` bit {k}: declared input but no adjacent lever at {cell:?} \
                         (not drivable)"
                    ));
                }
                PortDirection::Output if hw.lamp.is_none() => {
                    return Err(format!(
                        "port `{name}` bit {k}: declared output but no adjacent lamp at {cell:?} \
                         (not readable)"
                    ));
                }
                _ => {}
            }
            bits.push(hw);
        }
        let port = DesignPort {
            name: name.clone(),
            anchor,
            step,
            width,
            ty,
            direction,
            bits,
        };
        self.ports.insert(name.clone(), port);
        Ok(&self.ports[&name])
    }


    /// Sugar: declare a drivable input port (asserts lever capability).
    pub fn declare_input(
        &mut self,
        name: impl Into<String>,
        anchor: P3,
        step: P3,
        width: u8,
        ty: IoType,
    ) -> Result<&DesignPort, String> {
        self.declare_port(name, anchor, step, width, ty, PortDirection::Input)
    }


    /// Sugar: declare a readable output port (asserts lamp capability).
    pub fn declare_output(
        &mut self,
        name: impl Into<String>,
        anchor: P3,
        step: P3,
        width: u8,
        ty: IoType,
    ) -> Result<&DesignPort, String> {
        self.declare_port(name, anchor, step, width, ty, PortDirection::Output)
    }


    pub(super) fn base_block_string(&self, p: P3) -> Option<String> {
        self.base
            .get_block(p.0, p.1, p.2)
            .filter(|b| !crate::universal_schematic::is_air(b.get_name()))
            .map(|b| b.to_string())
    }


    /// The blocks the instance layers contribute, transformed — the overlay
    /// a hardware scan needs so it sees cell bodies as well as loose
    /// hardware. Built on demand; scans are one-shot (declaration, port
    /// resolution), never per-planned-cell.
    pub(super) fn instance_blocks(&self) -> BTreeMap<P3, String> {
        let mut out = BTreeMap::new();
        for inst in &self.instances {
            let cell = &self.cells[&inst.cell];
            let bbox = cell_bounds(&cell.schematic);
            for (bp, bs) in self.instance_local_blocks(inst) {
                let s = transform_state(&bs, inst.rot_y).to_string();
                if crate::universal_schematic::is_air(bs.get_name()) {
                    continue;
                }
                let p = transform_pos(bp, bbox.min, bbox.max, inst.rot_y, inst.at);
                out.insert(p, s);
            }
        }
        out
    }


    /// The block at `p`: loose layer first, then the instance overlay.
    pub(super) fn block_at(&self, p: P3, overlay: &BTreeMap<P3, String>) -> Option<String> {
        self.base_block_string(p)
            .or_else(|| overlay.get(&p).cloned())
    }


    /// The dust CONNECTION CELL for one piece of executor hardware: the cell
    /// itself when it already holds dust, else the first dust neighbour in
    /// [`AROUND`] order.
    pub(super) fn dust_tap(&self, hardware: P3, overlay: &BTreeMap<P3, String>) -> Option<P3> {
        if self
            .block_at(hardware, overlay)
            .is_some_and(|b| rblocks::is_dust(&b))
        {
            return Some(hardware);
        }
        AROUND.iter().map(|d| add(hardware, *d)).find(|q| {
            self.block_at(*q, overlay)
                .is_some_and(|b| rblocks::is_dust(&b))
        })
    }


    /// Hardware scan of one connection cell, seeing `overlay` (instance
    /// bodies) as well as the loose layer.
    pub(super) fn scan_bit_with(&self, cell: P3, overlay: &BTreeMap<P3, String>) -> BitHardware {
        let mut hw = BitHardware {
            connectable: self
                .block_at(cell, overlay)
                .is_some_and(|b| rblocks::is_dust(&b)),
            ..Default::default()
        };
        // Levers power adjacent dust: the 4 horizontal neighbours, the cell
        // above and the support below.
        for d in AROUND {
            let q = add(cell, d);
            if let Some(b) = self.block_at(q, overlay) {
                if hw.lever.is_none() && rblocks::is_lever(&b) {
                    hw.lever = Some(q);
                }
                if hw.lamp.is_none()
                    && crate::blockpedia::physics::descriptor(&b)
                        .is_some_and(|s| s.kind() == "minecraft:redstone_lamp")
                {
                    hw.lamp = Some(q);
                }
            }
        }
        hw
    }

}
