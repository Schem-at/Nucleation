//! Delta-based guarded transition replay graph for repeated input sequences on
//! an isolated simulation.
//!
//! No hash-only equality or layout guesses: every cached [`StateNode`] is
//! verified by exact canonical equality of world state, pending block/fluid
//! schedules, events, in-flight piston moves, torch burnout toggles, hopper
//! timers, inventories, comparator outputs, and RNG state.
//!
//! Unlike full-checkpoint caching (which clones and compares megabytes per hit
//! and runs out of budget at 1 slot on 2M-cell contraptions), this runner stores
//! a single base world snapshot plus compact sparse `(flat_idx, StateId)` deltas
//! (anchor diffs only on keyframes/action boundaries; incremental edge deltas
//! for intermediate 1-tick nodes) and transitions directly along verified graph
//! edges in O(|delta|) time.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use smallvec::SmallVec;

use super::{Pos, Simulation, StopReason};
use crate::behaviour::{ComparatorOutputs, PendingMove};
use crate::entity::ItemEntities;
use crate::inventory::InventoryMap;
use crate::pos::Bounds;
use crate::rng::JavaRandom;
use crate::schedule::{EventQueue, TickPriority};
use crate::state::StateId;

/// Memory budget for stored sparse block-state entries across all anchor nodes
/// and transition edges (~64 MiB at 8 bytes per `(u32, StateId)` entry).
const MAX_DELTA_ENTRIES: usize = 8_388_608;
const MAX_NODES: usize = 4096;
const MAX_EDGES: usize = 8192;
/// Store full diff-from-base on every `ANCHOR_STRIDE`th intermediate node (and
/// always on node 0, quiescent nodes, and action-boundary nodes) so exact world
/// state reconstruction walks at most `ANCHOR_STRIDE` tiny edge deltas.
const ANCHOR_STRIDE: usize = 64;

/// Counts since the runner was created. A bypass makes no cache lookup.
#[derive(Clone, Copy, Debug, Default)]
pub struct TransitionStats {
    /// Previously evaluated transitions installed.
    pub hits: u64,
    /// New input or unmatched state. Executes normal mc-tick.
    pub misses: u64,
    /// Ineligible requests sent directly to mc-tick.
    pub bypasses: u64,
    /// Time advanced by reusing previous transitions.
    pub reused_ticks: u64,
}

/// Boundary input applied immediately before advancing ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransitionAction {
    /// No boundary interaction; just advance ticks.
    None,
    /// Interact with the block at `Pos` (`Simulation::use_block`).
    UseBlock(Pos),
    /// Place `StateId` at `Pos` (`Simulation::place_block`).
    PlaceBlock(Pos, StateId),
}

impl From<Option<Pos>> for TransitionAction {
    #[inline]
    fn from(pos: Option<Pos>) -> Self {
        match pos {
            Some(p) => Self::UseBlock(p),
            None => Self::None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct RelMove {
    pos: Pos,
    state: StateId,
    carried: StateId,
    carried_short: Option<StateId>,
    remains: Option<StateId>,
    started_rel: i64,
    resolve_rel: i64,
    sweep: Option<crate::piston::Sweep>,
    source_piston: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct RelHopper {
    pos: Pos,
    cooldown: i32,
    /// `None` if never ticked (`ticked_at < 0`), `Some(-1)` if last ticked in
    /// the strictly past (`0 <= ticked_at < anchor_tick`, all of which are
    /// observationally identical on every future tick `>= anchor_tick`), or
    /// `Some(ticked_at - anchor_tick)` otherwise.
    ticked_rel: Option<i64>,
}

/// How a `StateNode` represents its world state relative to `base_states`.
#[derive(Clone)]
enum WorldRepr {
    /// Anchor node: sorted `(flat_idx, state)` entries differing from `base_states`.
    Anchor(Vec<(u32, StateId)>),
    /// Intermediate node: apply `edges[edge_idx].world_delta` on top of `nodes[parent_node]`.
    DeltaFrom {
        parent_node: usize,
        edge_idx: usize,
        depth: u16,
    },
}

/// Canonical time-normalized simulation state at an observation boundary.
#[derive(Clone)]
struct StateNode {
    world: WorldRepr,
    /// 256-bit BLAKE3 digest of the exact sorted `world_diff` (used to reject
    /// non-matches in O(1); exact world equality is still verified before a match).
    world_digest: [u8; 32],
    ticks_rel: Vec<(Pos, i64, TickPriority, i64)>,
    fluids_rel: Vec<(Pos, i64, TickPriority, i64)>,
    events: EventQueue,
    moves_rel: Vec<RelMove>,
    toggles_rel: Vec<(Pos, i64)>,
    hoppers_rel: Vec<RelHopper>,
    tickers: Vec<Pos>,
    inventories: InventoryMap,
    comparator_out: ComparatorOutputs,
    command_powered: HashMap<Pos, bool>,
    item_entities_no_rng: ItemEntities,
    hash: u64,
}

fn diff_and_digest(base_states: &[StateId], cur: &[StateId]) -> (Vec<(u32, StateId)>, [u8; 32]) {
    let mut world_diff = Vec::new();
    let mut hasher = blake3::Hasher::new();
    let mut chunk_buf = [0u8; 6 * 64];
    let mut chunk_len = 0usize;
    for (i, (&a, &b)) in base_states.iter().zip(cur.iter()).enumerate() {
        if a != b {
            let idx = i as u32;
            world_diff.push((idx, b));
            let ib = idx.to_le_bytes();
            let sb = b.raw().to_le_bytes();
            chunk_buf[chunk_len..chunk_len + 4].copy_from_slice(&ib);
            chunk_buf[chunk_len + 4..chunk_len + 6].copy_from_slice(&sb);
            chunk_len += 6;
            if chunk_len == chunk_buf.len() {
                hasher.update(&chunk_buf);
                chunk_len = 0;
            }
        }
    }
    if chunk_len > 0 {
        hasher.update(&chunk_buf[..chunk_len]);
    }
    let digest = *hasher.finalize().as_bytes();
    (world_diff, digest)
}

fn capture_non_world(sim: &Simulation, world_digest: [u8; 32]) -> StateNode {
    let anchor_tick = sim.tick;
    let anchor_bseq = sim.ticks.sequence();
    let anchor_fseq = sim.fluids.sequence();
    let ticks_rel = sim.ticks.snapshot_relative(anchor_tick, anchor_bseq);
    let fluids_rel = sim.fluids.snapshot_relative(anchor_tick, anchor_fseq);
    let events = sim.events.clone();
    let moves_rel: Vec<RelMove> = sim
        .moves
        .iter()
        .map(|m| RelMove {
            pos: m.pos,
            state: m.state,
            carried: m.carried,
            carried_short: m.carried_short,
            remains: m.remains,
            started_rel: (m.started_on as i128 - anchor_tick as i128) as i64,
            resolve_rel: (m.resolve_on as i128 - anchor_tick as i128) as i64,
            sweep: m.sweep,
            source_piston: m.source_piston,
        })
        .collect();
    let toggles_rel: Vec<(Pos, i64)> = sim
        .toggles
        .iter()
        .map(|&(p, t)| (p, (t as i128 - anchor_tick as i128) as i64))
        .collect();
    let mut hoppers_rel: Vec<RelHopper> = sim
        .hopper_state
        .iter()
        .map(|(&pos, h)| RelHopper {
            pos,
            cooldown: h.cooldown,
            ticked_rel: if h.ticked_at < 0 {
                None
            } else if h.ticked_at < anchor_tick as i64 {
                Some(-1)
            } else {
                Some(h.ticked_at - anchor_tick as i64)
            },
        })
        .collect();
    hoppers_rel.sort_unstable_by_key(|h| (h.pos.y, h.pos.z, h.pos.x));
    let mut item_entities_no_rng = sim.item_entities.clone();
    item_entities_no_rng.rng = None;
    item_entities_no_rng.next_id = 0;

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    world_digest.hash(&mut hasher);
    ticks_rel.len().hash(&mut hasher);
    for &(p, dt, prio, ds) in &ticks_rel {
        p.hash(&mut hasher);
        dt.hash(&mut hasher);
        (prio as i32).hash(&mut hasher);
        ds.hash(&mut hasher);
    }
    fluids_rel.len().hash(&mut hasher);
    events.peek().len().hash(&mut hasher);
    moves_rel.len().hash(&mut hasher);
    for m in &moves_rel {
        m.pos.hash(&mut hasher);
        m.state.raw().hash(&mut hasher);
        m.resolve_rel.hash(&mut hasher);
    }
    toggles_rel.len().hash(&mut hasher);
    hoppers_rel.len().hash(&mut hasher);
    for h in &hoppers_rel {
        h.pos.hash(&mut hasher);
        h.cooldown.hash(&mut hasher);
        h.ticked_rel.hash(&mut hasher);
    }
    sim.inventories.len().hash(&mut hasher);
    sim.comparator_out.len().hash(&mut hasher);
    sim.command_powered.len().hash(&mut hasher);
    sim.tickers.len().hash(&mut hasher);
    let hash = hasher.finish();

    StateNode {
        world: WorldRepr::Anchor(Vec::new()),
        world_digest,
        ticks_rel,
        fluids_rel,
        events,
        moves_rel,
        toggles_rel,
        hoppers_rel,
        tickers: sim.tickers.clone(),
        inventories: sim.inventories.clone(),
        comparator_out: sim.comparator_out.clone(),
        command_powered: sim.command_powered.clone(),
        item_entities_no_rng,
        hash,
    }
}

impl StateNode {
    fn meta_eq(&self, other: &Self) -> bool {
        self.hash == other.hash
            && self.world_digest == other.world_digest
            && self.ticks_rel == other.ticks_rel
            && self.fluids_rel == other.fluids_rel
            && self.events == other.events
            && self.moves_rel == other.moves_rel
            && self.toggles_rel == other.toggles_rel
            && self.hoppers_rel == other.hoppers_rel
            && self.tickers == other.tickers
            && self.inventories == other.inventories
            && self.comparator_out == other.comparator_out
            && self.command_powered == other.command_powered
            && self.item_entities_no_rng == other.item_entities_no_rng
    }
}

/// Apply sorted/unsorted `delta` onto a base diff map to verify exact world state.
fn verify_node_world_exact(
    nodes: &[StateNode],
    edges: &[TransitionEdge],
    base_states: &[StateId],
    node_id: usize,
    cur_diff: &[(u32, StateId)],
) -> bool {
    match &nodes[node_id].world {
        WorldRepr::Anchor(diff) => diff.as_slice() == cur_diff,
        WorldRepr::DeltaFrom { .. } => {
            // Walk back at most `ANCHOR_STRIDE` edges to the nearest anchor,
            // reconstruct its exact diff, and compare against `cur_diff`.
            let mut chain: SmallVec<[usize; 16]> = SmallVec::new();
            let mut cursor = node_id;
            let anchor_diff = loop {
                match &nodes[cursor].world {
                    WorldRepr::Anchor(d) => break d,
                    WorldRepr::DeltaFrom {
                        parent_node,
                        edge_idx,
                        ..
                    } => {
                        chain.push(*edge_idx);
                        cursor = *parent_node;
                    }
                }
            };
            let mut map: HashMap<u32, StateId> =
                HashMap::with_capacity(anchor_diff.len() + chain.len() * 8);
            for &(idx, st) in anchor_diff {
                map.insert(idx, st);
            }
            for &eidx in chain.iter().rev() {
                for &(idx, st) in &edges[eidx].world_delta {
                    if st == base_states[idx as usize] {
                        map.remove(&idx);
                    } else {
                        map.insert(idx, st);
                    }
                }
            }
            if map.len() != cur_diff.len() {
                return false;
            }
            cur_diff.iter().all(|&(idx, st)| map.get(&idx) == Some(&st))
        }
    }
}

struct TransitionEdge {
    to_node: usize,
    delta_tick: u64,
    delta_bseq: u64,
    delta_fseq: u64,
    delta_next_id: u32,
    /// Sparse `(flat_idx, new_state)` writes transforming `from_node -> to_node`.
    world_delta: Vec<(u32, StateId)>,
    inv_changed: bool,
    comp_changed: bool,
    hopper_changed: bool,
    tickers_changed: bool,
    cmd_changed: bool,
    /// `true` iff no strictly intermediate tick inside `(0, delta_tick)` was
    /// quiescent (guaranteed when `delta_tick <= 1` or recorded under
    /// `stop_on_quiescent == true`).
    quiescent_free_interior: bool,
    /// `true` iff `to_node` was quiescent immediately after this edge ran.
    ended_quiescent: bool,
    /// When `Some(draws)`, the transition only invoked `next_int(1)` `draws`
    /// times (seed-independent when `sim.rng.is_some()`).
    forced_draws: Option<u32>,
    /// Exact RNG before/after when `forced_draws.is_none()` (including `None`).
    rng_before: Option<JavaRandom>,
    rng_after: Option<JavaRandom>,
}

/// Owned delta-based transition replay cache that can be stored alongside a
/// [`Simulation`] (e.g. inside `FabricRegionEngine`) for silent Tier 3
/// auto-compilation of repeating piston/dynamic contraptions.
///
/// Callers MUST invoke [`TransitionCache::clear`] on structural edits or
/// configuration changes and [`TransitionCache::note_state_changed`] after
/// external state mutations (e.g. `use_block`, redstone signal toggles, or
/// checkpoint restores) so `current_node` is re-verified by exact equality.
#[derive(Default)]
pub struct TransitionCache {
    base_bounds: Option<Bounds>,
    base_states: Vec<StateId>,
    /// Mirror of `sim.world.raw_states()` at the last known node so computing
    /// `world_delta` on a miss is a single linear pass with zero merge allocs.
    last_states: Vec<StateId>,
    last_states_valid: bool,
    nodes: Vec<StateNode>,
    node_buckets: HashMap<u64, SmallVec<[usize; 2]>>,
    edges: Vec<TransitionEdge>,
    edges_by_key: HashMap<(usize, TransitionAction, u64), SmallVec<[usize; 2]>>,
    /// Outgoing `TransitionAction::None` edges per source node for adaptive
    /// multi-hop chaining across variable slice sizes (e.g. live warps).
    none_edges_from: HashMap<usize, SmallVec<[usize; 4]>>,
    /// Exact verified node ID of the simulation when known (`None` before first
    /// eligible transition or after an external interaction/bypass/edit).
    current_node: Option<usize>,
    stored_delta_entries: usize,
    stats: TransitionStats,
}

impl TransitionCache {
    /// Create an empty transition cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inspect reuse counters.
    pub fn stats(&self) -> TransitionStats {
        self.stats
    }

    /// Number of learned state nodes currently cached.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Number of learned transition edges currently cached.
    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Forget the current verified node pointer while keeping the learned
    /// graph intact. Use after player interactions (`use_block`), signal
    /// toggles, or checkpoint restores so the next step matches the exact
    /// post-input anchor node in O(|world|) once, then resumes O(1) chaining.
    pub fn note_state_changed(&mut self) {
        self.current_node = None;
        self.last_states_valid = false;
    }

    /// Drop all learned nodes and edges (e.g. after structural circuit edits).
    pub fn clear(&mut self) {
        self.base_bounds = None;
        self.base_states.clear();
        self.last_states.clear();
        self.last_states_valid = false;
        self.nodes.clear();
        self.node_buckets.clear();
        self.edges.clear();
        self.edges_by_key.clear();
        self.none_edges_from.clear();
        self.current_node = None;
        self.stored_delta_entries = 0;
    }

    fn eligible(s: &Simulation) -> bool {
        let e = &s.item_entities;
        (s.tick > 0 || (s.toggles.is_empty() && s.hopper_state.is_empty()))
            && s.tick < (1u64 << 62)
            && s.ticks.sequence() < (1u64 << 62)
            && s.fluids.sequence() < (1u64 << 62)
            && s.ticks.is_running_empty()
            && s.fluids.is_running_empty()
            && !s.in_tick
            && !s.behaviours.has_custom
            && s.commands.is_empty()
            && s.log.is_none()
            && s.ent_log.is_none()
            && s.inv_log.is_none()
            && s.upd_log.is_none()
            && s.timeline.is_none()
            && !s.record_block_events
            && !crate::diagnostics::tracing()
            && !s.random_ticks_matter()
            && s.unknown_seen.is_empty()
            && s.updates.is_empty()
            && s.pending.is_empty()
            && s.bodies.is_empty()
            && s.minecarts.is_empty()
            && s.tnts.is_empty()
            && s.arrows.is_empty()
            && s.wind_charges.is_empty()
            && s.breeze_ai.is_empty()
            && s.players.is_empty()
            && s.pending_exited_items.is_empty()
            && s.pending_exited_minecarts.is_empty()
            && s.pending_exited_arrows.is_empty()
            && s.world.creaking_hearts.is_empty()
            && s.world.working.is_empty()
            && s.world.jukebox_ticks.is_empty()
            && e.items.is_empty()
            && e.contents.is_empty()
            && e.others.is_empty()
            && e.eggs.is_empty()
            && e.falling.is_empty()
            && e.pending_spawns.is_empty()
            && e.wire_orientation.is_none()
            && e.refusal.is_none()
    }

    fn execute(
        sim: &mut Simulation,
        action: TransitionAction,
        ticks: u64,
        stop_on_quiescent: bool,
    ) -> StopReason {
        match action {
            TransitionAction::None => {}
            TransitionAction::UseBlock(p) => {
                sim.use_block(p);
            }
            TransitionAction::PlaceBlock(p, sid) => {
                sim.place_block(p, sid);
            }
        }
        if stop_on_quiescent {
            sim.run_until_quiescent(ticks)
        } else {
            sim.run(ticks)
        }
    }

    fn ensure_base(&mut self, sim: &Simulation) {
        let cur_bounds = sim.world.bounds();
        if self.base_bounds != Some(cur_bounds) {
            self.clear();
            self.base_bounds = Some(cur_bounds);
            let cur = sim.world.raw_states();
            self.base_states = cur.to_vec();
            self.last_states = cur.to_vec();
            self.last_states_valid = true;
        }
    }

    fn sync_last_states_from_world(&mut self, sim: &Simulation) {
        let cur = sim.world.raw_states();
        if self.last_states.len() != cur.len() {
            self.last_states = cur.to_vec();
        } else {
            self.last_states.copy_from_slice(cur);
        }
        self.last_states_valid = true;
    }

    /// Look up or insert the current simulation state as an anchor node.
    fn intern_anchor_node(&mut self, sim: &Simulation) -> Option<usize> {
        let (world_diff, digest) = diff_and_digest(&self.base_states, sim.world.raw_states());
        let mut node = capture_non_world(sim, digest);
        if let Some(bucket) = self.node_buckets.get(&node.hash) {
            for &id in bucket {
                if self.nodes[id].meta_eq(&node)
                    && verify_node_world_exact(
                        &self.nodes,
                        &self.edges,
                        &self.base_states,
                        id,
                        &world_diff,
                    )
                {
                    return Some(id);
                }
            }
        }
        if self.nodes.len() >= MAX_NODES
            || self.stored_delta_entries + world_diff.len() > MAX_DELTA_ENTRIES
        {
            return None;
        }
        let id = self.nodes.len();
        self.stored_delta_entries += world_diff.len();
        node.world = WorldRepr::Anchor(world_diff);
        self.node_buckets.entry(node.hash).or_default().push(id);
        self.nodes.push(node);
        Some(id)
    }

    /// Atomically install a verified chain of one or more edges onto `sim`.
    /// Validates every arithmetic bound before mutating `sim`.
    fn install_edge_chain(&mut self, sim: &mut Simulation, chain: &[usize]) -> bool {
        let Some(&last_eidx) = chain.last() else {
            return true;
        };
        let last_edge = &self.edges[last_eidx];
        let to_node = &self.nodes[last_edge.to_node];

        let mut total_dt = 0u64;
        let mut total_dbseq = 0u64;
        let mut total_dfseq = 0u64;
        let mut total_dnext_id = 0u32;
        let mut inv_changed = false;
        let mut comp_changed = false;
        let mut hopper_changed = false;
        let mut tickers_changed = false;
        let mut cmd_changed = false;
        for &eidx in chain {
            let e = &self.edges[eidx];
            let Some(dt) = total_dt.checked_add(e.delta_tick) else {
                return false;
            };
            let Some(db) = total_dbseq.checked_add(e.delta_bseq) else {
                return false;
            };
            let Some(df) = total_dfseq.checked_add(e.delta_fseq) else {
                return false;
            };
            let Some(dn) = total_dnext_id.checked_add(e.delta_next_id) else {
                return false;
            };
            total_dt = dt;
            total_dbseq = db;
            total_dfseq = df;
            total_dnext_id = dn;
            inv_changed |= e.inv_changed;
            comp_changed |= e.comp_changed;
            hopper_changed |= e.hopper_changed;
            tickers_changed |= e.tickers_changed;
            cmd_changed |= e.cmd_changed;
        }

        let Some(new_tick) = sim.tick.checked_add(total_dt) else {
            return false;
        };
        let Some(new_bseq) = sim.ticks.sequence().checked_add(total_dbseq) else {
            return false;
        };
        let Some(new_fseq) = sim.fluids.sequence().checked_add(total_dfseq) else {
            return false;
        };
        let Some(new_next_id) = sim.item_entities.next_id.checked_add(total_dnext_id) else {
            return false;
        };

        // Pre-validate all relative tick conversions so we never partially mutate `sim`.
        for m in &to_node.moves_rel {
            if u64::try_from(new_tick as i128 + m.started_rel as i128).is_err()
                || u64::try_from(new_tick as i128 + m.resolve_rel as i128).is_err()
            {
                return false;
            }
        }
        for &(_, dt) in &to_node.toggles_rel {
            if u64::try_from(new_tick as i128 + dt as i128).is_err() {
                return false;
            }
        }
        for &(_, dt, _, ds) in &to_node.ticks_rel {
            if u64::try_from(new_tick as i128 + dt as i128).is_err()
                || u64::try_from(new_bseq as i128 + ds as i128).is_err()
            {
                return false;
            }
        }
        for &(_, dt, _, ds) in &to_node.fluids_rel {
            if u64::try_from(new_tick as i128 + dt as i128).is_err()
                || u64::try_from(new_fseq as i128 + ds as i128).is_err()
            {
                return false;
            }
        }

        // 1. Apply sparse world block-state deltas sequentially in O(|sum delta|).
        for &eidx in chain {
            let delta = &self.edges[eidx].world_delta;
            if !delta.is_empty() {
                sim.world.apply_state_delta(delta);
                // Keep `last_states` invalid lazily — only synced on an actual miss!
                self.last_states_valid = false;
            }
        }

        // 2. Time-shift tick & fluid schedules.
        sim.tick = new_tick;
        let _ = sim
            .ticks
            .install_relative(&to_node.ticks_rel, new_tick, new_bseq);
        let _ = sim
            .fluids
            .install_relative(&to_node.fluids_rel, new_tick, new_fseq);

        // 3. Events.
        if to_node.events.is_empty() {
            if !sim.events.is_empty() {
                let _ = sim.events.take();
            }
        } else {
            sim.events = to_node.events.clone();
        }

        // 4. Moving blocks.
        sim.moves.clear();
        if !to_node.moves_rel.is_empty() {
            sim.moves.reserve(to_node.moves_rel.len());
            for m in &to_node.moves_rel {
                let started_on = (new_tick as i128 + m.started_rel as i128) as u64;
                let resolve_on = (new_tick as i128 + m.resolve_rel as i128) as u64;
                sim.moves.push(PendingMove {
                    pos: m.pos,
                    state: m.state,
                    carried: m.carried,
                    carried_short: m.carried_short,
                    remains: m.remains,
                    started_on,
                    resolve_on,
                    sweep: m.sweep,
                    source_piston: m.source_piston,
                });
            }
            sim.world.move_pos_invalidate();
        }

        // 5. Torch burnout toggles.
        sim.toggles.clear();
        if !to_node.toggles_rel.is_empty() {
            sim.toggles.reserve(to_node.toggles_rel.len());
            for &(p, dt) in &to_node.toggles_rel {
                sim.toggles.push((p, (new_tick as i128 + dt as i128) as u64));
            }
        }

        // 6. Hoppers, inventories, comparators, tickers, command_powered —
        //    skip cloning unchanged maps!
        if !hopper_changed {
            if total_dt != 0 && !sim.hopper_state.is_empty() {
                let past_tick = (new_tick as i64 - 1).max(0);
                for h in sim.hopper_state.values_mut() {
                    if h.ticked_at >= 0 {
                        h.ticked_at = past_tick;
                    }
                }
            }
        } else {
            sim.hopper_state.clear();
            for h in &to_node.hoppers_rel {
                sim.hopper_state.insert(
                    h.pos,
                    crate::behaviour::HopperState {
                        cooldown: h.cooldown,
                        ticked_at: match h.ticked_rel {
                            Some(dt) => new_tick as i64 + dt,
                            None => -1,
                        },
                    },
                );
            }
            sim.hot_tickers_key = None;
            sim.tickers_rest_gen = None;
        }
        if inv_changed {
            sim.inventories = to_node.inventories.clone();
            sim.world.bump_inv_gen();
            sim.hot_tickers_key = None;
            sim.tickers_rest_gen = None;
        }
        if comp_changed {
            for (&pos, &old_v) in &sim.comparator_out {
                if to_node.comparator_out.get(&pos).copied() != Some(old_v) {
                    sim.world.mark_dirty_comparator(pos);
                }
            }
            for (&pos, &new_v) in &to_node.comparator_out {
                if sim.comparator_out.get(&pos).copied() != Some(new_v) {
                    sim.world.mark_dirty_comparator(pos);
                }
            }
            sim.comparator_out = to_node.comparator_out.clone();
            sim.world.bump_gen();
        }
        if tickers_changed {
            sim.tickers.clone_from(&to_node.tickers);
            sim.hot_tickers_key = None;
            sim.tickers_rest_gen = None;
        }
        if cmd_changed {
            sim.command_powered = to_node.command_powered.clone();
        }

        // 7. RNG & monotonic entity-id update.
        sim.item_entities.next_id = new_next_id;
        for &eidx in chain {
            let e = &self.edges[eidx];
            if let Some(draws) = e.forced_draws {
                if let Some(r) = sim.item_entities.rng.as_mut() {
                    for _ in 0..draws {
                        r.next_int(1);
                    }
                }
            } else {
                sim.item_entities.rng = e.rng_after.clone();
            }
        }

        self.current_node = Some(last_edge.to_node);
        true
    }

    /// Apply `action` and advance up to `ticks` (stopping early on quiescence
    /// when `stop_on_quiescent` is `true`). Returns `(stop_reason, hit_cache)`.
    pub fn advance_until(
        &mut self,
        sim: &mut Simulation,
        action: TransitionAction,
        ticks: u64,
        stop_on_quiescent: bool,
    ) -> (StopReason, bool) {
        if stop_on_quiescent && action == TransitionAction::None && sim.is_quiescent() {
            return (StopReason::Quiescent, false);
        }
        if ticks == 0
            || !Self::eligible(sim)
            || ticks > 1_000_000
            || (action == TransitionAction::None
                && ticks <= 4
                && sim.is_quiescent()
                && sim.tickers.is_empty())
        {
            self.current_node = None;
            self.last_states_valid = false;
            self.stats.bypasses += 1;
            return (Self::execute(sim, action, ticks, stop_on_quiescent), false);
        }

        if sim.compiled_tick_active() {
            sim.flush_and_drop_compiled();
        }
        self.ensure_base(sim);

        // Determine current canonical node ID (O(1) on consecutive eligible steps!).
        let mut from_node = match self.current_node {
            Some(id) => id,
            None => match self.intern_anchor_node(sim) {
                Some(id) => {
                    self.current_node = Some(id);
                    id
                }
                None => {
                    self.clear();
                    self.ensure_base(sim);
                    match self.intern_anchor_node(sim) {
                        Some(id) => {
                            self.current_node = Some(id);
                            id
                        }
                        None => {
                            self.stats.bypasses += 1;
                            return (Self::execute(sim, action, ticks, stop_on_quiescent), false);
                        }
                    }
                }
            },
        };

        // 1. O(1) exact edge lookup from `(from_node, action, ticks)`.
        if let Some(candidates) = self.edges_by_key.get(&(from_node, action, ticks)) {
            let mut matched = None;
            for &eidx in candidates {
                let edge = &self.edges[eidx];
                if stop_on_quiescent && !edge.quiescent_free_interior {
                    continue;
                }
                let rng_ok = if edge.forced_draws.is_some() {
                    sim.item_entities.rng.is_some()
                } else {
                    sim.item_entities.rng == edge.rng_before
                };
                if rng_ok {
                    matched = Some(eidx);
                    break;
                }
            }
            if let Some(eidx) = matched {
                let dt = self.edges[eidx].delta_tick;
                let ended_q = self.edges[eidx].ended_quiescent;
                if self.install_edge_chain(sim, &[eidx]) {
                    self.stats.hits += 1;
                    self.stats.reused_ticks += dt;
                    let reason = if stop_on_quiescent {
                        if ended_q {
                            StopReason::Quiescent
                        } else {
                            StopReason::BudgetExhausted
                        }
                    } else {
                        StopReason::Completed
                    };
                    return (reason, true);
                }
                self.clear();
                self.ensure_base(sim);
                let Some(id) = self.intern_anchor_node(sim) else {
                    self.stats.bypasses += 1;
                    return (Self::execute(sim, action, ticks, stop_on_quiescent), false);
                };
                self.current_node = Some(id);
                from_node = id;
            }
        }

        // 2. Adaptive multi-hop chaining for `TransitionAction::None` across
        //    variable slice budgets (e.g. live warps or 1-tick -> warp reuse).
        let mut remaining = ticks;
        let mut hit_prefix = false;
        if action == TransitionAction::None && self.none_edges_from.contains_key(&from_node) {
            let mut chain: SmallVec<[usize; 64]> = SmallVec::new();
            let mut cursor = from_node;
            let mut jumped_ticks = 0u64;
            let mut reached_quiescent = false;
            let mut sim_rng = sim.item_entities.rng.clone();

            while remaining > 0 && chain.len() < 4096 {
                let Some(outs) = self.none_edges_from.get(&cursor) else {
                    break;
                };
                let mut best: Option<(usize, u64)> = None;
                for &eidx in outs {
                    let e = &self.edges[eidx];
                    if e.delta_tick == 0 || e.delta_tick > remaining {
                        continue;
                    }
                    if stop_on_quiescent && !e.quiescent_free_interior {
                        continue;
                    }
                    let rng_ok = if e.forced_draws.is_some() {
                        sim_rng.is_some()
                    } else {
                        sim_rng == e.rng_before
                    };
                    if !rng_ok {
                        continue;
                    }
                    if best.is_none_or(|(_, best_dt)| e.delta_tick > best_dt) {
                        best = Some((eidx, e.delta_tick));
                    }
                }
                let Some((eidx, dt)) = best else {
                    break;
                };
                let e = &self.edges[eidx];
                chain.push(eidx);
                cursor = e.to_node;
                remaining -= dt;
                jumped_ticks += dt;
                if let Some(draws) = e.forced_draws {
                    if let Some(r) = sim_rng.as_mut() {
                        for _ in 0..draws {
                            r.next_int(1);
                        }
                    }
                } else {
                    sim_rng = e.rng_after.clone();
                }
                if stop_on_quiescent && e.ended_quiescent {
                    reached_quiescent = true;
                    break;
                }
            }

            if !chain.is_empty() {
                if self.install_edge_chain(sim, &chain) {
                    self.stats.hits += 1;
                    self.stats.reused_ticks += jumped_ticks;
                    hit_prefix = true;
                    if reached_quiescent {
                        return (StopReason::Quiescent, true);
                    }
                    if remaining == 0 {
                        let reason = if stop_on_quiescent {
                            StopReason::BudgetExhausted
                        } else {
                            StopReason::Completed
                        };
                        return (reason, true);
                    }
                    from_node = cursor;
                } else {
                    self.clear();
                    self.ensure_base(sim);
                    let Some(id) = self.intern_anchor_node(sim) else {
                        self.stats.bypasses += 1;
                        return (Self::execute(sim, action, ticks, stop_on_quiescent), false);
                    };
                    self.current_node = Some(id);
                    from_node = id;
                    remaining = ticks;
                }
            }
        }

        // 3. Cache miss (or uncached tail after a prefix hit): snapshot pre-step
        //    world into `last_states`, run normal vanilla-exact mc-tick, then
        //    record the compact delta edge.
        self.stats.misses += 1;
        if !self.last_states_valid {
            self.sync_last_states_from_world(sim);
        }
        let exec_action = if hit_prefix {
            TransitionAction::None
        } else {
            action
        };
        let before_tick = sim.tick;
        let before_bseq = sim.ticks.sequence();
        let before_fseq = sim.fluids.sequence();
        let before_next_id = sim.item_entities.next_id;
        let rng_before = sim.item_entities.rng.clone();
        if let Some(rng) = sim.item_entities.rng.as_mut() {
            rng.forced_draws = Some(0);
        }
        let result = Self::execute(sim, exec_action, remaining, stop_on_quiescent);
        let forced_draws = sim
            .item_entities
            .rng
            .as_mut()
            .and_then(|r| r.forced_draws.take());

        let recordable = matches!(
            result,
            StopReason::Completed | StopReason::Quiescent | StopReason::BudgetExhausted
        );
        let actual_dt = sim.tick.saturating_sub(before_tick);
        if recordable
            && actual_dt > 0
            && Self::eligible(sim)
            && self.base_bounds == Some(sim.world.bounds())
            && sim.item_entities.next_id >= before_next_id
            && self.edges.len() < MAX_EDGES
        {
            // Compute exact `world_delta` directly from `last_states -> cur_states`
            // and update `last_states` in place in the same single pass!
            let cur = sim.world.raw_states();
            let mut world_delta = Vec::new();
            for (i, (prev, &now)) in self.last_states.iter_mut().zip(cur.iter()).enumerate() {
                if *prev != now {
                    world_delta.push((i as u32, now));
                    *prev = now;
                }
            }
            let (world_diff, digest) = diff_and_digest(&self.base_states, cur);
            let mut candidate_node = capture_non_world(sim, digest);

            // Check if destination already exists in the graph (exact equality!).
            let existing_to = self.node_buckets.get(&candidate_node.hash).and_then(|bucket| {
                bucket.iter().copied().find(|&id| {
                    self.nodes[id].meta_eq(&candidate_node)
                        && verify_node_world_exact(
                            &self.nodes,
                            &self.edges,
                            &self.base_states,
                            id,
                            &world_diff,
                        )
                })
            });

            let eidx = self.edges.len();
            let ended_quiescent = sim.is_quiescent();
            let to_node = if let Some(id) = existing_to {
                id
            } else {
                let parent_depth = match self.nodes[from_node].world {
                    WorldRepr::Anchor(_) => 0u16,
                    WorldRepr::DeltaFrom { depth, .. } => depth,
                };
                let make_anchor = exec_action != TransitionAction::None
                    || ended_quiescent
                    || usize::from(parent_depth) + 1 >= ANCHOR_STRIDE;
                let extra_entries =
                    world_delta.len() + if make_anchor { world_diff.len() } else { 0 };
                if self.nodes.len() >= MAX_NODES
                    || self.stored_delta_entries + extra_entries > MAX_DELTA_ENTRIES
                {
                    self.current_node = None;
                    return (result, hit_prefix);
                }
                let id = self.nodes.len();
                if make_anchor {
                    self.stored_delta_entries += world_diff.len();
                    candidate_node.world = WorldRepr::Anchor(world_diff);
                } else {
                    candidate_node.world = WorldRepr::DeltaFrom {
                        parent_node: from_node,
                        edge_idx: eidx,
                        depth: parent_depth + 1,
                    };
                }
                self.node_buckets
                    .entry(candidate_node.hash)
                    .or_default()
                    .push(id);
                self.nodes.push(candidate_node);
                id
            };

            if self.stored_delta_entries + world_delta.len() <= MAX_DELTA_ENTRIES {
                let a = &self.nodes[from_node];
                let b = &self.nodes[to_node];
                let edge = TransitionEdge {
                    to_node,
                    delta_tick: actual_dt,
                    delta_bseq: sim.ticks.sequence() - before_bseq,
                    delta_fseq: sim.fluids.sequence() - before_fseq,
                    delta_next_id: sim.item_entities.next_id - before_next_id,
                    inv_changed: a.inventories != b.inventories,
                    comp_changed: a.comparator_out != b.comparator_out,
                    hopper_changed: a.hoppers_rel != b.hoppers_rel,
                    tickers_changed: a.tickers != b.tickers,
                    cmd_changed: a.command_powered != b.command_powered,
                    quiescent_free_interior: actual_dt <= 1 || stop_on_quiescent,
                    ended_quiescent,
                    world_delta,
                    forced_draws,
                    rng_before,
                    rng_after: if forced_draws.is_some() {
                        None
                    } else {
                        sim.item_entities.rng.clone()
                    },
                };
                self.stored_delta_entries += edge.world_delta.len();
                self.edges.push(edge);
                self.edges_by_key
                    .entry((from_node, exec_action, remaining))
                    .or_default()
                    .push(eidx);
                if actual_dt != remaining {
                    self.edges_by_key
                        .entry((from_node, exec_action, actual_dt))
                        .or_default()
                        .push(eidx);
                }
                if exec_action == TransitionAction::None {
                    self.none_edges_from
                        .entry(from_node)
                        .or_default()
                        .push(eidx);
                }
            }
            self.current_node = Some(to_node);
        } else {
            self.current_node = None;
            self.last_states_valid = false;
        }
        (result, hit_prefix)
    }

    /// Apply `action` at the current tick boundary, then advance exactly
    /// `ticks` game ticks.
    pub fn advance_action(
        &mut self,
        sim: &mut Simulation,
        action: TransitionAction,
        ticks: u64,
    ) -> StopReason {
        self.advance_until(sim, action, ticks, false).0
    }
}

/// Owns exclusive access to one simulation. Configuration (physics tables,
/// origin, behavior registry, etc.) stays fixed for the lifetime of the cache.
/// No mutable access escapes without first flushing every learned transition.
pub struct TransitionRunner<'a> {
    sim: &'a mut Simulation,
    cache: TransitionCache,
}

impl Simulation {
    /// Opt into reuse between explicit observation boundaries. Start a fresh
    /// runner when changing a circuit. Recording or entities select normal ticks.
    pub fn transitions(&mut self) -> TransitionRunner<'_> {
        self.flush_and_drop_compiled();
        TransitionRunner {
            sim: self,
            cache: TransitionCache::new(),
        }
    }
}

impl TransitionRunner<'_> {
    /// Read live state at the current observation boundary.
    pub fn simulation(&self) -> &Simulation {
        self.sim
    }

    /// Inspect reuse counters.
    pub fn stats(&self) -> TransitionStats {
        self.cache.stats()
    }

    /// Invalidate learned transitions before an edit or configuration change.
    pub fn simulation_mut(&mut self) -> &mut Simulation {
        self.cache.clear();
        self.sim
    }

    /// Optionally interact once, then advance exactly `ticks` game ticks.
    /// Use one-tick calls to observe each intermediate piston position.
    pub fn advance(&mut self, input: Option<Pos>, ticks: u64) -> StopReason {
        self.cache
            .advance_action(self.sim, TransitionAction::from(input), ticks)
    }

    /// Apply `action` at the current tick boundary, then advance exactly
    /// `ticks` game ticks. Reuses verified sparse-delta graph edges on hit.
    pub fn advance_action(&mut self, action: TransitionAction, ticks: u64) -> StopReason {
        self.cache.advance_action(self.sim, action, ticks)
    }
}
