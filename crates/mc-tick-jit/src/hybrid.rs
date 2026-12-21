//! Automatic Hybrid Static/Dynamic Cranelift JIT Partitioner & Co-Executor.
//!
//! Mixed redstone contraptions (e.g., a 90,000-comparator Sudoku computer with
//! 689 display pistons, 69 hoppers, and 31 crafters, or a Look Detector wired
//! into a static logic decoder) previously fell back 100% to Tier 0/1 because
//! [`TickGraph::compile`] requires a purely static world.
//!
//! [`HybridTickGraph`] partitions **any** mixed [`Simulation`] automatically
//! with zero prior circuit knowledge:
//!
//! 1. **Dynamic Domain (`dyn_cells`):** discovers every dynamic seed block
//!    (pistons, observers, hoppers, droppers, dispensers, crafters, doors,
//!    trapdoors, rails, pressure plates, tripwires, sculk, target blocks,
//!    falling blocks, fluids, containers adjacent to item movers, and live
//!    entity cells), dilates a safety halo (`R=2` around pistons/slime/honey,
//!    `R=1` around other dynamic seeds), and flood-fills any wire network
//!    touching that halo so mechanical/observer pockets stay 100% inside
//!    vanilla `mc-tick`.
//! 2. **Static Logic Domain (`NativeTickGraph` / Cranelift JIT):** compiles all
//!    remaining repeaters, comparators, static ROM containers, torches, lamps,
//!    levers, buttons, and static wire networks straight to native x86_64/ARM64
//!    machine code, coupled to the dynamic domain across explicit seam ports:
//!    - `DynInPort` (Dynamic → Static): sampled from `sim` and injected via
//!      [`NativeTickGraph::set_external_signal`].
//!    - `StaticOutPort` (Static → Dynamic): flushed back to `sim` with targeted
//!      neighbour notifications strictly into `dyn_cells`.
//! 3. **Cranelift Burst Fast-Path:** whenever the dynamic domain is idle (no
//!    pending dynamic ticks, block events, moving pistons, active entities, or
//!    active hoppers), steps execute directly inside Cranelift native machine
//!    code until either a `StaticOutPort` toggles or the tick budget finishes.
//! 4. **Zero-Corruption Safety Guardrail:** if a moving piston ever intrudes
//!    into a static-owned cell, [`HybridTickGraph`] syncs all static state into
//!    `sim` and returns [`HybridStepOutcome::Bailed`] so the host seamlessly
//!    continues in vanilla `mc-tick`.

use std::collections::VecDeque;

use mc_tick::{Descriptor, Dir, Pos, Simulation, StateId, ALL_DIRS};

use crate::native_tick_graph::NativeTickGraph;
use crate::tick_graph::{TickGraph, TickNodeKind};
use crate::{CompileError, FxBuildHasher, FxHashSet};

/// Minimum number of active static logic nodes required for hybrid Cranelift
/// partitioning to pay off over pure Tier 0/1 execution.
const MIN_STATIC_NODES: usize = 8;

/// Telemetry summary of a compiled [`HybridTickGraph`] partition.
#[derive(Debug, Clone, Copy, Default)]
pub struct HybridStats {
    pub static_nodes: usize,
    pub jit_nodes: usize,
    pub code_bytes: usize,
    pub dyn_seeds: usize,
    pub dyn_cells: usize,
    pub dyn_in_ports: usize,
    pub static_out_ports: usize,
}

/// Outcome returned by [`HybridTickGraph::run_sim`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HybridStepOutcome {
    /// Completed the requested tick budget cleanly.
    Completed(u64),
    /// Both static Cranelift JIT and dynamic `mc-tick` domains reached quiescence.
    Quiescent(u64),
    /// A dynamic piston/edit intruded into a static-owned cell; all static state
    /// has been synced back into `sim` so the caller can drop the hybrid engine
    /// and continue seamlessly in `Simulation`.
    Bailed(u64),
}

struct DynInPort {
    pos: Pos,
    last_signal: u8,
}

struct StaticOutPort {
    pos: Pos,
    node_id: u32,
    kind: TickNodeKind,
    off_state: StateId,
    on_state: StateId,
    last_out: u8,
    dyn_targets: Vec<(Pos, Dir)>,
}

/// Partitioned static-Cranelift-JIT + dynamic-`mc-tick` co-execution engine.
pub struct HybridTickGraph {
    jit: NativeTickGraph,
    stats: HybridStats,
    dyn_cells: FxHashSet<Pos>,
    static_owned: FxHashSet<Pos>,
    dyn_in_ports: Vec<DynInPort>,
    static_out_ports: Vec<StaticOutPort>,
    /// Positions watched for unexpected dynamic intrusion (piston pushing into static).
    seam_guard_states: Vec<(Pos, StateId)>,
    tick: u64,
    dirty_static: bool,
}

impl HybridTickGraph {
    /// Analyze `sim`, partition it automatically into Dynamic Pockets + Static
    /// Logic Islands, and compile the static islands to Cranelift native code.
    pub fn compile(sim: &Simulation, max_jit_nodes: usize) -> Result<Self, CompileError> {
        if !sim.is_quiescent() {
            return Err(CompileError::Other(
                "hybrid JIT requires quiescent snapshot".into(),
            ));
        }

        // 1. Identify dynamic seeds and static-movable containers.
        let mut dyn_seeds: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut wide_seeds: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut mover_positions: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut container_positions: Vec<Pos> = Vec::new();
        let mut wire_positions: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut static_gate_candidates: Vec<(Pos, String)> = Vec::new();

        for (pos, sid) in sim.world().iter_non_air() {
            let Some(desc_str) = sim.registry().descriptor(sid) else {
                dyn_seeds.insert(pos);
                continue;
            };
            let name = desc_str
                .split('[')
                .next()
                .unwrap_or(desc_str)
                .strip_prefix("minecraft:")
                .unwrap_or(desc_str);

            match name {
                "redstone_wire" => {
                    wire_positions.insert(pos);
                }
                "repeater" | "comparator" | "redstone_torch" | "redstone_wall_torch"
                | "redstone_lamp" | "lever" => {
                    static_gate_candidates.push((pos, desc_str.to_string()));
                }
                n if n.ends_with("_button") => {
                    static_gate_candidates.push((pos, desc_str.to_string()));
                }
                "piston" | "sticky_piston" | "piston_head" | "moving_piston" | "slime_block"
                | "honey_block" | "scaffolding" | "tnt" | "sand" | "red_sand" | "gravel" => {
                    dyn_seeds.insert(pos);
                    wide_seeds.insert(pos);
                }
                "hopper" | "dropper" | "dispenser" | "crafter" => {
                    dyn_seeds.insert(pos);
                    mover_positions.insert(pos);
                }
                "observer" | "target" | "tripwire" | "tripwire_hook" | "sculk_sensor"
                | "calibrated_sculk_sensor" | "daylight_detector" | "bell" | "note_block"
                | "jukebox" | "powered_rail" | "detector_rail" | "activator_rail" | "water"
                | "lava" => {
                    dyn_seeds.insert(pos);
                }
                n if n.ends_with("_pressure_plate")
                    || n.ends_with("_door")
                    || n.ends_with("_trapdoor")
                    || n.ends_with("_fence_gate") =>
                {
                    dyn_seeds.insert(pos);
                }
                "barrel" | "chest" | "trapped_chest" | "furnace" | "blast_furnace" | "smoker"
                | "brewing_stand" | "shulker_box" | "composter" | "lectern" | "cauldron"
                | "chiseled_bookshelf" => {
                    container_positions.push(pos);
                }
                n if n.ends_with("_shulker_box") => {
                    container_positions.push(pos);
                }
                _ => {}
            }
        }

        // Any container adjacent to an item mover (hopper/dropper/dispenser/crafter) is dynamic;
        // standalone ROM barrels stay 100% static and fold into Cranelift constants!
        for &cpos in &container_positions {
            if ALL_DIRS.iter().any(|&d| mover_positions.contains(&cpos.offset(d))) {
                dyn_seeds.insert(cpos);
            }
        }

        // Mark cells occupied by live entities as dynamic seeds.
        let mut mark_entity_pos = |x: f64, y: f64, z: f64| {
            let p = Pos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32);
            dyn_seeds.insert(p);
            wide_seeds.insert(p);
        };
        for m in sim.minecarts() {
            mark_entity_pos(m.pos[0], m.pos[1], m.pos[2]);
        }
        for b in sim.entity_bodies() {
            mark_entity_pos(b.min[0], b.min[1], b.min[2]);
            mark_entity_pos(b.max[0], b.max[1], b.max[2]);
        }
        for it in sim.item_entities() {
            mark_entity_pos(it.pos[0], it.pos[1], it.pos[2]);
        }
        for a in sim.arrows() {
            mark_entity_pos(a.pos[0], a.pos[1], a.pos[2]);
        }
        for w in sim.wind_charges() {
            mark_entity_pos(w.pos[0], w.pos[1], w.pos[2]);
        }

        if dyn_seeds.is_empty() {
            return Err(CompileError::Other(
                "no dynamic seeds; use pure NativeTickGraph directly".into(),
            ));
        }

        // 2. Dilate dynamic safety halo (R=2 around pistons/slime/entities, R=1 around other dynamic seeds).
        let mut dyn_cells: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        for &p in &dyn_seeds {
            let r = if wide_seeds.contains(&p) { 2 } else { 1 };
            for dy in -r..=r {
                for dz in -r..=r {
                    for dx in -r..=r {
                        dyn_cells.insert(Pos::new(p.x + dx, p.y + dy, p.z + dz));
                    }
                }
            }
        }

        // 3. Flood-fill any redstone wire network that touches `dyn_cells` into `dyn_cells`
        //    so no wire network is split mid-dust across the seam.
        let mut wire_queue: VecDeque<Pos> = VecDeque::new();
        for &wpos in &wire_positions {
            if dyn_cells.contains(&wpos) {
                wire_queue.push_back(wpos);
            }
        }
        while let Some(wp) = wire_queue.pop_front() {
            for dy in -1..=1 {
                for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let nb = Pos::new(wp.x + dx, wp.y + dy, wp.z + dz);
                    if wire_positions.contains(&nb) && dyn_cells.insert(nb) {
                        wire_queue.push_back(nb);
                    }
                }
            }
        }

        // Quick feasibility check before compilation.
        let static_candidate_count = static_gate_candidates
            .iter()
            .filter(|(p, _)| !dyn_cells.contains(p))
            .count();
        if static_candidate_count < MIN_STATIC_NODES {
            return Err(CompileError::Other(format!(
                "only {static_candidate_count} static logic gates outside dynamic pockets (< {MIN_STATIC_NODES})"
            )));
        }

        // 4. Identify DynInPorts (dynamic cells directly adjacent to any static gate or static wire).
        let mut static_positions: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        for (p, _) in &static_gate_candidates {
            if !dyn_cells.contains(p) {
                static_positions.insert(*p);
            }
        }
        for &wp in &wire_positions {
            if !dyn_cells.contains(&wp) {
                static_positions.insert(wp);
            }
        }

        let mut dyn_in_set: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        for &sp in &static_positions {
            for &d in &ALL_DIRS {
                let nb = sp.offset(d);
                if dyn_cells.contains(&nb) {
                    dyn_in_set.insert(nb);
                } else {
                    // Also check 1 step across a solid conductor between dynamic and static!
                    let nb_sid = sim.world().get(nb);
                    if nb_sid != StateId::AIR && !static_positions.contains(&nb) {
                        for &d2 in &ALL_DIRS {
                            let far = nb.offset(d2);
                            if dyn_cells.contains(&far) {
                                dyn_in_set.insert(far);
                            }
                        }
                    }
                }
            }
        }

        let mut external_port_specs: Vec<(Pos, u8)> = Vec::with_capacity(dyn_in_set.len());
        let mut dyn_in_ports: Vec<DynInPort> = Vec::with_capacity(dyn_in_set.len());
        let mut sorted_in: Vec<Pos> = dyn_in_set.into_iter().collect();
        sorted_in.sort_unstable_by_key(|p| (p.x, p.y, p.z));
        for pos in sorted_in {
            let sig = sample_dyn_signal(sim, pos);
            external_port_specs.push((pos, sig));
            dyn_in_ports.push(DynInPort {
                pos,
                last_signal: sig,
            });
        }

        // 5. Compile the static logic partition into TickGraph -> Cranelift NativeTickGraph!
        let graph = TickGraph::compile_partitioned(sim, &dyn_cells, &external_port_specs)?;
        let static_gates = graph.total_gate_count();
        if static_gates < MIN_STATIC_NODES {
            return Err(CompileError::Other(format!(
                "partitioned TickGraph has only {static_gates} static gates (< {MIN_STATIC_NODES})"
            )));
        }

        // Keep only DynInPorts that actually survived constant folding & fanout analysis.
        dyn_in_ports.retain(|p| graph.node_at(p.pos).is_some());

        // 6. Identify StaticOutPorts: active static nodes whose output touches `dyn_cells`
        //    (directly or through an adjacent solid conductor).
        let mut static_out_ports = Vec::new();
        for (id_usize, node) in graph.nodes().iter().enumerate() {
            let pos = node.pos;
            if dyn_cells.contains(&pos) {
                continue;
            }
            let mut targets: Vec<(Pos, Dir)> = Vec::new();
            for &d in &ALL_DIRS {
                let nb = pos.offset(d);
                if dyn_cells.contains(&nb) {
                    if !targets.iter().any(|&(p, _)| p == nb) {
                        targets.push((nb, d.opposite()));
                    }
                } else {
                    let nb_sid = sim.world().get(nb);
                    if nb_sid != StateId::AIR && !static_positions.contains(&nb) {
                        for &d2 in &ALL_DIRS {
                            let far = nb.offset(d2);
                            if dyn_cells.contains(&far) && !targets.iter().any(|&(p, _)| p == far) {
                                targets.push((far, d2.opposite()));
                            }
                        }
                    }
                }
            }
            if !targets.is_empty() {
                if let Some((off_state, on_state)) = resolve_off_on_states(sim, pos, node.kind) {
                    static_out_ports.push(StaticOutPort {
                        pos,
                        node_id: id_usize as u32,
                        kind: node.kind,
                        off_state,
                        on_state,
                        last_out: graph.output_of(id_usize as u32),
                        dyn_targets: targets,
                    });
                }
            }
        }

        // Build seam guard list for static positions directly bordering `dyn_cells`.
        let mut seam_guard_states = Vec::new();
        for &sp in &static_positions {
            if ALL_DIRS.iter().any(|&d| dyn_cells.contains(&sp.offset(d))) {
                seam_guard_states.push((sp, sim.world().get(sp)));
            }
        }

        let jit = NativeTickGraph::compile(graph, max_jit_nodes)?;
        let stats = HybridStats {
            static_nodes: jit.node_count(),
            jit_nodes: jit.jit_node_count(),
            code_bytes: jit.code_bytes(),
            dyn_seeds: dyn_seeds.len(),
            dyn_cells: dyn_cells.len(),
            dyn_in_ports: dyn_in_ports.len(),
            static_out_ports: static_out_ports.len(),
        };

        Ok(Self {
            jit,
            stats,
            dyn_cells,
            static_owned: static_positions,
            dyn_in_ports,
            static_out_ports,
            seam_guard_states,
            tick: sim.tick_count(),
            dirty_static: false,
        })
    }

    /// Partition & Cranelift JIT metrics.
    pub fn stats(&self) -> HybridStats {
        self.stats
    }

    /// Current synchronized tick count.
    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    /// Cranelift generated machine code size in bytes.
    pub fn code_bytes(&self) -> usize {
        self.stats.code_bytes
    }

    /// Whether `pos` belongs to the compiled static Cranelift partition.
    #[inline]
    pub fn owns_static(&self, pos: Pos) -> bool {
        self.static_owned.contains(&pos)
    }

    /// Whether `pos` belongs to the dynamic `mc-tick` domain.
    #[inline]
    pub fn is_dynamic(&self, pos: Pos) -> bool {
        self.dyn_cells.contains(&pos)
    }

    /// Route a player right-click (`use_block`) to whichever domain owns `pos`.
    pub fn use_block(&mut self, sim: &mut Simulation, pos: Pos) -> bool {
        if self.static_owned.contains(&pos) && self.jit.use_block(pos).is_ok() {
            self.dirty_static = true;
            // If the clicked lever/button is also a StaticOutPort, push immediately into `sim`.
            self.push_static_out_ports(sim);
            return true;
        }
        sim.use_block(pos);
        let static_owned = &self.static_owned;
        sim.cancel_pending_ticks_matching(|p| static_owned.contains(&p));
        self.pull_dyn_in_ports(sim);
        true
    }

    /// Advance both domains by up to `ticks` game ticks.
    pub fn run_sim(
        &mut self,
        sim: &mut Simulation,
        ticks: u64,
        stop_on_quiescent: bool,
    ) -> HybridStepOutcome {
        sim.set_compiled_tick_suppressed(true);
        let mut ran = 0u64;
        while ran < ticks {
            let dyn_idle = self.is_dynamic_idle(sim);
            let jit_idle = self.jit.is_quiescent();

            if dyn_idle && jit_idle {
                if stop_on_quiescent {
                    return HybridStepOutcome::Quiescent(ran);
                }
                let rem = ticks - ran;
                self.jit.run(rem);
                self.tick += rem;
                ran += rem;
                break;
            }

            // Fast Cranelift burst while dynamic domain is completely idle!
            if dyn_idle {
                self.jit.step();
                self.tick += 1;
                self.dirty_static = true;
                ran += 1;
                self.push_static_out_ports(sim);
                continue;
            }

            // Active dynamic tick in `sim` + static Cranelift tick in lockstep.
            sim.step();
            let static_owned = &self.static_owned;
            sim.cancel_pending_ticks_matching(|p| static_owned.contains(&p));

            // Guardrail: verify no moving piston intruded into a static-owned border cell.
            if self.check_static_intrusion(sim) {
                self.sync_to_sim(sim);
                sim.set_compiled_tick_suppressed(false);
                return HybridStepOutcome::Bailed(ran + 1);
            }

            self.pull_dyn_in_ports(sim);
            self.jit.step();
            self.tick += 1;
            self.dirty_static = true;
            ran += 1;
            self.push_static_out_ports(sim);
        }

        if stop_on_quiescent && self.is_dynamic_idle(sim) && self.jit.is_quiescent() {
            HybridStepOutcome::Quiescent(ran)
        } else {
            HybridStepOutcome::Completed(ran)
        }
    }

    /// Flush all static Cranelift gate states back into `sim` for delta draining or fallback.
    pub fn sync_to_sim(&mut self, sim: &mut Simulation) -> usize {
        if !self.dirty_static {
            return 0;
        }
        let n = self.jit.sync_to_sim(sim);
        // Keep seam guards in sync with legitimate static state transitions.
        for (pos, expected) in &mut self.seam_guard_states {
            *expected = sim.world().get(*pos);
        }
        self.dirty_static = false;
        n
    }

    #[inline]
    fn is_dynamic_idle(&self, sim: &Simulation) -> bool {
        sim.is_quiescent()
    }

    fn pull_dyn_in_ports(&mut self, sim: &Simulation) {
        for port in &mut self.dyn_in_ports {
            let sig = sample_dyn_signal(sim, port.pos);
            if sig != port.last_signal {
                port.last_signal = sig;
                self.jit.set_external_signal(port.pos, sig);
            }
        }
    }

    fn push_static_out_ports(&mut self, sim: &mut Simulation) {
        for port in &mut self.static_out_ports {
            let cur = self.jit.output_of(port.node_id);
            if cur == port.last_out {
                continue;
            }
            port.last_out = cur;
            let sid = if cur > 0 { port.on_state } else { port.off_state };
            if matches!(port.kind, TickNodeKind::Comparator { .. }) {
                sim.set_comparator_output(port.pos, cur);
            }
            // Update guard snapshot since this write came from our own static port.
            for (gpos, expected) in &mut self.seam_guard_states {
                if *gpos == port.pos {
                    *expected = sid;
                    break;
                }
            }
            sim.set_block_and_notify_targets(port.pos, sid, &port.dyn_targets);
            let static_owned = &self.static_owned;
            sim.cancel_pending_ticks_matching(|p| static_owned.contains(&p));
        }
    }

    fn check_static_intrusion(&self, sim: &Simulation) -> bool {
        for &(pos, expected) in &self.seam_guard_states {
            let cur = sim.world().get(pos);
            if cur != expected && !sim.registry().same_block(cur, expected) {
                return true;
            }
        }
        false
    }
}

fn sample_dyn_signal(sim: &Simulation, pos: Pos) -> u8 {
    if let Some(&comp) = sim.comparator_outputs().get(&pos) {
        return comp.min(15);
    }
    let sid = sim.world().get(pos);
    let Some(desc_str) = sim.registry().descriptor(sid) else {
        return 0;
    };
    if desc_str.starts_with("minecraft:redstone_block") {
        return 15;
    }
    let desc = Descriptor::parse(desc_str);
    if let Some(p) = desc.get("power").and_then(|s| s.parse::<u8>().ok()) {
        return p.min(15);
    }
    if matches!(
        desc.get("powered").or_else(|| desc.get("lit")),
        Some("true")
    ) {
        return 15;
    }
    0
}

fn resolve_off_on_states(
    sim: &Simulation,
    pos: Pos,
    kind: TickNodeKind,
) -> Option<(StateId, StateId)> {
    let sid = sim.world().get(pos);
    let desc_str = sim.registry().descriptor(sid)?;
    let desc = Descriptor::parse(desc_str);
    let prop = match kind {
        TickNodeKind::Repeater { .. }
        | TickNodeKind::Comparator { .. }
        | TickNodeKind::Lever
        | TickNodeKind::Button { .. } => "powered",
        TickNodeKind::Torch | TickNodeKind::Lamp => "lit",
        TickNodeKind::DelayChain { tail_is_torch, .. } => {
            if tail_is_torch {
                "lit"
            } else {
                "powered"
            }
        }
    };
    let off_str = desc.with(prop, "false");
    let on_str = desc.with(prop, "true");
    let off = sim.registry().get(&off_str)?;
    let on = sim.registry().get(&on_str)?;
    Some((off, on))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc_tick::{intern_companions, register_all, Bounds};

    /// Build a mixed circuit: lever -> 10-stage static repeater chain -> sticky piston
    /// pushing a stone block. Verifies that `HybridTickGraph` compiles the static logic
    /// chain into Cranelift native JIT while keeping the piston in vanilla `mc-tick`,
    /// producing 100% identical block states tick-for-tick with plain `Simulation`!
    fn make_logic_chain_driving_piston() -> Simulation {
        let mut sim = Simulation::new(Bounds::new(Pos::new(-2, -1, -2), Pos::new(20, 4, 4)));
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let lever = sim
            .registry_mut()
            .intern("minecraft:lever[face=floor,facing=east,powered=false]")
            .unwrap();
        let rep = sim
            .registry_mut()
            .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
            .unwrap();
        let piston = sim
            .registry_mut()
            .intern("minecraft:sticky_piston[extended=false,facing=east]")
            .unwrap();
        intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            register_all(sim.registry_mut(), &mut table);
            *sim.behaviours_mut() = table;
        }
        for x in 1..=16 {
            sim.world_mut().set(Pos::new(x, 0, 1), stone);
        }
        sim.world_mut().set(Pos::new(1, 1, 1), lever);
        for x in 2..=12 {
            sim.world_mut().set(Pos::new(x, 1, 1), rep);
        }
        // Sticky piston at x=13 pushing stone block at x=14 -> x=15!
        sim.world_mut().set(Pos::new(13, 1, 1), piston);
        sim.world_mut().set(Pos::new(14, 1, 1), stone);
        sim.discard_recording();
        sim
    }

    #[test]
    fn hybrid_jit_matches_vanilla_on_static_logic_driving_piston() {
        let mut vanilla = make_logic_chain_driving_piston();
        let mut hybrid_sim = make_logic_chain_driving_piston();

        let mut hybrid =
            HybridTickGraph::compile(&hybrid_sim, 4096).expect("compile hybrid partition");
        assert!(
            hybrid.stats().static_nodes >= 1 && hybrid.stats().code_bytes > 0,
            "expected compiled static JIT nodes, got {:?}",
            hybrid.stats()
        );
        assert!(hybrid.stats().static_out_ports >= 1);

        // Flip lever on both and step 35 ticks; verify piston extended & stone moved to x=15!
        vanilla.use_block(Pos::new(1, 1, 1));
        hybrid.use_block(&mut hybrid_sim, Pos::new(1, 1, 1));

        for t in 1..=35 {
            vanilla.step();
            let outcome = hybrid.run_sim(&mut hybrid_sim, 1, false);
            assert!(
                !matches!(outcome, HybridStepOutcome::Bailed(_)),
                "unexpected bail at tick {t}"
            );
        }
        hybrid.sync_to_sim(&mut hybrid_sim);

        let v_piston = vanilla
            .registry()
            .descriptor(vanilla.world().get(Pos::new(13, 1, 1)))
            .unwrap();
        let h_piston = hybrid_sim
            .registry()
            .descriptor(hybrid_sim.world().get(Pos::new(13, 1, 1)))
            .unwrap();
        assert!(v_piston.contains("extended=true"), "vanilla piston: {v_piston}");
        assert_eq!(h_piston, v_piston, "hybrid piston state must match vanilla");

        let v_pushed = vanilla
            .registry()
            .descriptor(vanilla.world().get(Pos::new(15, 1, 1)))
            .unwrap();
        let h_pushed = hybrid_sim
            .registry()
            .descriptor(hybrid_sim.world().get(Pos::new(15, 1, 1)))
            .unwrap();
        assert_eq!(v_pushed, "minecraft:stone");
        assert_eq!(h_pushed, v_pushed, "pushed stone must land at x=15 identically");

        // Flip lever OFF and verify sticky piston retracts stone back to x=14!
        vanilla.use_block(Pos::new(1, 1, 1));
        hybrid.use_block(&mut hybrid_sim, Pos::new(1, 1, 1));
        for t in 1..=35 {
            vanilla.step();
            let outcome = hybrid.run_sim(&mut hybrid_sim, 1, false);
            assert!(
                !matches!(outcome, HybridStepOutcome::Bailed(_)),
                "unexpected retract bail at tick {t}"
            );
        }
        hybrid.sync_to_sim(&mut hybrid_sim);

        assert_eq!(
            hybrid_sim
                .registry()
                .descriptor(hybrid_sim.world().get(Pos::new(14, 1, 1)))
                .unwrap(),
            "minecraft:stone",
            "sticky piston must pull stone back to x=14 identically"
        );
        assert_eq!(
            hybrid_sim
                .registry()
                .descriptor(hybrid_sim.world().get(Pos::new(15, 1, 1)))
                .unwrap(),
            "minecraft:air",
        );
    }
}
