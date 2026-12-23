//! Design: the composition document over cells, loose blocks and buses.
//!
//! See `redstone-eda/DESIGN_SPEC.md` for the co-designed model. A `Design`
//! is a Photoshop-style layer stack over a shared coordinate space:
//!
//! - a **loose block layer** (the base schematic — endpoint hardware placed
//!   with plain `set_block`),
//! - **instance layers** referencing typed cells (schematic + embedded
//!   [`CellContract`]) through a transform,
//! - **bus layers** owning their routed voxel fragments, with per-bus state
//!   `intended | routed | FAILED(reason)` — unroutability is a *state*, not
//!   an exception.
//!
//! `flatten()` collapses the stack into ONE self-describing
//! [`UniversalSchematic`] with a named region per layer and the merged
//! contract embedded — the artifact is itself placeable as a cell.
//!
//! Buses realize the verified vertical 2y-pitch form
//! (`redstone-eda/bus8_*.py`): axis-aligned runs (with one implicit L
//! corner per waypoint pair) between the driver, optional gates and the
//! primary sink, implicit dip-under crossings ported from `bus8_cross.py`
//! v2 as template data, fanout branches for extra sinks and explicit
//! wired-OR merges for extra drivers (`route_bus_or`).
//!
//! Phase 2 Lane A adds the INTERFERENCE model and drag APIs: a spatial
//! [`OccupancyIndex`] (loose blocks + instance footprints + influence
//! halos + routed fragments), [`Design::move_instance`] /
//! [`Design::move_gate`] computing the affected bus set and co-rerouting
//! it deterministically in bounded rounds, and [`Design::check`] gaining
//! STA/skew plus per-bus net-class rule enforcement. Moves always succeed
//! (they are the document's truth); buses fail into a visible
//! `BusState::Failed`, never a half-routed fragment.


mod editing;
mod instances;
mod planner;
mod routing;
mod types;
mod verify;

pub use types::*;
#[cfg(feature = "simulation")]
pub use verify::executor_extra_states;

#[cfg(test)]
use crate::design_decay::{tile_dust_debt, CROSSING_ALLOWANCE, DUST_BUDGET};
#[cfg(test)]
use crate::io_contract::{CellContract, LayoutFunction, PortDirection};
#[cfg(test)]
use crate::routing::engine::blocks as rblocks;
use crate::UniversalSchematic;
use std::collections::{BTreeMap, BTreeSet};

/// The composition document. See module docs.
#[derive(Clone, Debug)]
pub struct Design {
    name: String,
    base: UniversalSchematic,
    cells: BTreeMap<String, CellDef>,
    instances: Vec<Instance>,
    ports: BTreeMap<String, DesignPort>,
    buses: BTreeMap<String, BusLayer>,
    auto_promote: bool,
    /// GEOMETRY REVISION per bus layer — see [`Design::changed_layers_since`].
    /// Runtime-only (never serialized): a reloaded document starts every layer
    /// at revision 1, which is correct, because a fresh reader has drawn
    /// nothing yet.
    bus_revs: BTreeMap<String, u64>,
    /// Monotonic clock stamped into `bus_revs`.
    rev_clock: u64,
}


impl Design {
    /// An empty design.
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        Design {
            base: UniversalSchematic::new(name.clone()),
            name,
            cells: BTreeMap::new(),
            instances: Vec::new(),
            ports: BTreeMap::new(),
            buses: BTreeMap::new(),
            auto_promote: true,
            bus_revs: BTreeMap::new(),
            rev_clock: 0,
        }
    }


    /// The current geometry revision. Read it BEFORE a mutating call, pass it
    /// to [`Design::changed_layers_since`] after, and redraw exactly the
    /// layers it names.
    pub fn layer_revision(&self) -> u64 {
        self.rev_clock
    }


    /// Bus layers whose realized geometry may have been REWRITTEN since
    /// revision `rev`, in name order. This is the studio's redraw set, and it
    /// is **complete by construction**: the revision is stamped at every
    /// single write to a layer's fragment, so no operation can change a layer
    /// without naming it. Specifically it includes
    ///
    /// - the bus an operation was aimed at, whether it ended `Routed` or
    ///   `FAILED` (both directions of the transition are stamped);
    /// - every bus RIPPED and co-rerouted because a moved instance's
    ///   footprint, influence halo, or PORTS touched it;
    /// - every bus amended INDIRECTLY — a crossing stamps a through-bus
    ///   station into a bus that was never ripped and is not otherwise named
    ///   in any report. Missing these is the classic "I moved a component and
    ///   the bus didn't update" stale-mesh bug;
    /// - every bus DELETED (a layer named here that [`Design::bus`] no longer
    ///   knows is a removal: drop the mesh).
    ///
    /// It may over-report: a bus ripped and re-routed to byte-identical
    /// geometry is still named. Redrawing it is wasted work, never a wrong
    /// picture, and `tests/design_reroute_stress.rs` pins the guarantee by
    /// comparing this set against a block-by-block diff.
    pub fn changed_layers_since(&self, rev: u64) -> Vec<String> {
        self.bus_revs
            .iter()
            .filter(|(_, r)| **r > rev)
            .map(|(n, _)| n.clone())
            .collect()
    }


    /// Stamp a layer as rewritten. Called from EVERY write to a bus
    /// fragment — including the indirect ones (crossing amendments) — so
    /// [`Design::changed_layers_since`] cannot under-report.
    pub(super) fn touch_bus(&mut self, name: &str) {
        self.rev_clock += 1;
        self.bus_revs.insert(name.to_string(), self.rev_clock);
    }


    /// Every bus layer's realized geometry — the independent oracle the
    /// changed-layer contract is tested against (and a cheap way for a caller
    /// that would rather diff than track revisions).
    pub fn bus_geometry(&self) -> BTreeMap<String, BTreeMap<P3, String>> {
        self.buses
            .iter()
            .map(|(n, b)| (n.clone(), b.fragment.clone()))
            .collect()
    }


    /// Bus layers whose blocks actually differ from a [`Design::bus_geometry`]
    /// snapshot, in name order — appearances and removals included.
    pub fn layers_differing_from(
        &self,
        before: &BTreeMap<String, BTreeMap<P3, String>>,
    ) -> Vec<String> {
        let now = self.bus_geometry();
        let mut out: BTreeSet<String> = BTreeSet::new();
        for (n, frag) in &now {
            if before.get(n) != Some(frag) {
                out.insert(n.clone());
            }
        }
        for n in before.keys() {
            if !now.contains_key(n) {
                out.insert(n.clone());
            }
        }
        out.into_iter().collect()
    }


    /// A design whose loose block layer is `base` (endpoint hardware placed
    /// with raw `set_block`, the `design_step1.py` workflow).
    pub fn for_schematic(name: impl Into<String>, base: UniversalSchematic) -> Self {
        let mut d = Design::new(name);
        d.base = base;
        d
    }


    /// Does [`Design::route_bus`] promote executor-only endpoints by itself?
    /// On by default.
    pub fn auto_promote(&self) -> bool {
        self.auto_promote
    }


    /// Turn automatic promotion off (or back on).
    ///
    /// With it ON — the default — routing to a community cell's LEVER input
    /// just works: `route_bus` switches the port to [`PortMode::Bus`] first and
    /// records what it did. With it OFF, such a bus is refused with the
    /// instruction to promote explicitly, which is what a UI wants when the
    /// user must confirm a hardware change before it happens.
    pub fn set_auto_promote(&mut self, on: bool) {
        self.auto_promote = on;
    }


    /// The design name.
    pub fn name(&self) -> &str {
        &self.name
    }


    /// The loose block layer.
    pub fn base(&self) -> &UniversalSchematic {
        &self.base
    }


    /// A declared port.
    pub fn port(&self, name: &str) -> Option<&DesignPort> {
        self.ports.get(name)
    }


    /// A bus layer.
    pub fn bus(&self, name: &str) -> Option<&BusLayer> {
        self.buses.get(name)
    }


    /// The resolved bit mapping of a width-adapted bus, as JSON, plus the
    /// sentence to show the user — `null` when the widths matched.
    ///
    /// `{"map":{...},"note":"u1.bcd_hundreds[3] -> u3.bcd[4], msb-aligned; sink
    /// bit(s) 0 left undriven, which reads 0"}`
    pub fn bus_width_map_json(&self, name: &str) -> Result<String, String> {
        let bus = self
            .buses
            .get(name)
            .ok_or_else(|| format!("unknown bus `{name}`"))?;
        Ok(match &bus.width_map {
            None => "null".to_string(),
            Some(m) => format!(
                "{{\"map\":{},\"note\":{:?}}}",
                m.to_json(),
                m.note(
                    &bus.driver,
                    bus.sinks.first().map(String::as_str).unwrap_or("?")
                )
            ),
        })
    }


    /// The state of a bus layer.
    pub fn bus_state(&self, name: &str) -> Option<&BusState> {
        self.buses.get(name).map(|b| &b.state)
    }


    /// The document's parts, for the serialization module.
    #[allow(clippy::type_complexity)]
    pub(crate) fn io_parts(
        &self,
    ) -> (
        &str,
        &UniversalSchematic,
        &BTreeMap<String, CellDef>,
        &[Instance],
        &BTreeMap<String, DesignPort>,
        &BTreeMap<String, BusLayer>,
    ) {
        (
            &self.name,
            &self.base,
            &self.cells,
            &self.instances,
            &self.ports,
            &self.buses,
        )
    }


    /// Rebuild a design from deserialized parts (serialization module
    /// only — the loading format is responsible for internal consistency).
    pub(crate) fn from_io_parts(
        name: String,
        base: UniversalSchematic,
        cells: BTreeMap<String, CellDef>,
        instances: Vec<Instance>,
        ports: BTreeMap<String, DesignPort>,
        buses: BTreeMap<String, BusLayer>,
    ) -> Self {
        Design {
            name,
            base,
            cells,
            instances,
            ports,
            buses,
            // Policy, not document state: a reloaded design routes the same way
            // a fresh one does.
            auto_promote: true,
            // A reloaded document starts every layer at revision 0: a fresh
            // reader has drawn nothing yet, so nothing needs reporting until
            // the first edit.
            bus_revs: BTreeMap::new(),
            rev_clock: 0,
        }
    }
}

#[cfg(test)]
mod tests;
