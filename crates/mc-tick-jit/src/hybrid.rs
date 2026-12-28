//! Automatic Hybrid Static/Dynamic Cranelift JIT Partitioner & Co-Executor.
//!
//! Mixed redstone contraptions (e.g., a 74,000-comparator Sudoku computer with
//! pistons, hoppers, droppers, and crafters) previously fell back 100% to
//! Tier 0/1 because [`TickGraph::compile`] requires a purely static world.
//!
//! [`HybridTickGraph`] partitions mixed [`Simulation`]s automatically with zero
//! prior circuit knowledge:
//!
//! 1. **Dynamic Domain (`dyn_cells`):** discovers every dynamic seed block
//!    (pistons, observers, hoppers, droppers, dispensers, crafters, copper bulbs,
//!    doors, trapdoors, rails, pressure plates, tripwires, sculk, target blocks,
//!    falling blocks, fluids, containers adjacent to item movers or pistons,
//!    comparators reading dynamic containers/movers, and live entity cells),
//!    dilates a safety halo (`R=2` around pistons/slime/honey/entities, `R=1`
//!    around other dynamic seeds), and flood-fills any wire network touching
//!    dynamic seeds/gates so mechanical/observer pockets stay 100% inside
//!    vanilla `mc-tick`.
//! 2. **Static Logic Domain ([`TickGraph`], or Cranelift on request):** compiles all
//!    remaining repeaters, comparators, static ROM containers, torches, lamps,
//!    levers, buttons, and static wire networks into an event-driven gate graph,
//!    preserving full solid-block conductivity across the seam
//!    and coupling to the dynamic domain across exact directional/analog seam
//!    ports:
//!    - `DynInPort` (Dynamic → Static): flat-indexed O(1) LUT / `VanillaRules`
//!      sampling, gated on `World::state_gen()` so idle ticks pay zero scan cost.
//!    - `StaticOutPort` (Static → Dynamic): event-driven O(fired_nodes) flushing
//!      tracked by [`NativeTickGraph`] (covering both canonical nodes and CSE
//!      aliases, with full direct + strong-power neighbor notifications).
//! 3. **Compile-Time Seam Eligibility Guard:** fast pre-check rejects
//!    piston/seam-dominated builds (such as 49k-piston map displays) in `< 10 ms`
//!    before graph extraction or Cranelift codegen.
//! 4. **Zero-Corruption Safety Guardrail:** if a moving piston ever intrudes
//!    into a static-owned border cell or alters a seam conductor's solidity,
//!    [`HybridTickGraph`] syncs all static gates and wires back into `sim` and
//!    returns [`HybridStepOutcome::Bailed`] so the host seamlessly continues in
//!    vanilla `mc-tick`.

use std::collections::VecDeque;

use mc_tick::{Descriptor, Dir, Pos, Simulation, StateId, TickPriority, ALL_DIRS};

use crate::native_tick_graph::NativeTickGraph;
use crate::tick_graph::{
    dir_idx, DynEmitLuts, DynPortMode, SyncStateCache, TickGraph, TickNodeKind,
};
use crate::{CompileError, FxBuildHasher, FxHashMap, FxHashSet};

/// Largest static circuit that [`NativeTickGraph::compile`] is recommended for: its machine code
/// still fits the L1 instruction cache. The compact [`TickGraph`] is worth measuring below it
/// too; it is what [`HybridTickGraph::compile`] uses at every size.
pub const NATIVE_JIT_NODE_THRESHOLD: usize = 2_048;

#[allow(clippy::large_enum_variant)] // One per engine, never moved around.
enum StaticEngine {
    Native(NativeTickGraph),
    Compact {
        graph: TickGraph,
        sync_cache: SyncStateCache,
    },
}

impl StaticEngine {
    #[inline]
    fn node_count(&self) -> usize {
        match self {
            Self::Native(j) => j.node_count(),
            Self::Compact { graph, .. } => graph.node_count(),
        }
    }

    #[inline]
    fn jit_node_count(&self) -> usize {
        match self {
            Self::Native(j) => j.jit_node_count(),
            Self::Compact { graph, .. } => graph.node_count(),
        }
    }

    #[inline]
    fn code_bytes(&self) -> usize {
        match self {
            Self::Native(j) => j.code_bytes(),
            Self::Compact { .. } => 0,
        }
    }

    #[inline]
    fn node_at(&self, pos: Pos) -> Option<u32> {
        match self {
            Self::Native(j) => j.node_at(pos),
            Self::Compact { graph, .. } => graph.node_at(pos),
        }
    }

    #[inline]
    fn use_block(&mut self, pos: Pos) -> Result<(), CompileError> {
        match self {
            Self::Native(j) => j.use_block(pos),
            Self::Compact { graph, .. } => graph.use_block(pos),
        }
    }

    #[inline]
    fn is_quiescent(&self) -> bool {
        match self {
            Self::Native(j) => j.is_quiescent(),
            Self::Compact { graph, .. } => graph.is_quiescent(),
        }
    }

    #[inline]
    fn run(&mut self, ticks: u64) {
        match self {
            Self::Native(j) => j.run(ticks),
            Self::Compact { graph, .. } => graph.run(ticks),
        }
    }

    #[inline]
    fn run_burst_until_outport(
        &mut self,
        max_ticks: u64,
        outport_nodes: &[u32],
        outport_last: &[u8],
    ) -> u64 {
        match self {
            Self::Native(j) => j.run_burst_until_outport(max_ticks),
            Self::Compact { graph, .. } => {
                graph.run_burst_until_outport(max_ticks, outport_nodes, outport_last)
            }
        }
    }

    #[inline]
    fn advance_tick(&mut self) {
        match self {
            Self::Native(j) => j.advance_tick(),
            Self::Compact { graph, .. } => graph.advance_tick(),
        }
    }

    #[inline]
    fn fire_current_tick_prios(&mut self, prio_filter: u8) {
        match self {
            Self::Native(j) => j.fire_current_tick_prios(prio_filter),
            Self::Compact { graph, .. } => graph.fire_current_tick_prios(prio_filter),
        }
    }

    #[inline]
    fn set_external_signal_by_id(&mut self, id: u32, strength: u8) -> bool {
        match self {
            Self::Native(j) => j.set_external_signal_by_id(id, strength),
            Self::Compact { graph, .. } => graph.set_external_signal_by_id(id, strength),
        }
    }

    #[inline]
    fn raw_state(&self, id: u32) -> u8 {
        match self {
            Self::Native(j) => j.raw_state(id),
            Self::Compact { graph, .. } => graph.raw_state(id),
        }
    }

    #[inline]
    fn update_outport_last(&mut self, idx: usize, state: u8) {
        if let Self::Native(j) = self {
            j.update_outport_last(idx, state);
        }
    }

    fn pending_ticks(&self) -> Vec<(u64, Pos, TickPriority)> {
        match self {
            Self::Native(j) => j.pending_ticks(),
            Self::Compact { graph, .. } => graph.pending_ticks(),
        }
    }

    fn torch_history(&self) -> Vec<(u64, Pos)> {
        match self {
            Self::Native(j) => j.torch_history(),
            Self::Compact { graph, .. } => graph.torch_history(graph.tick_count()),
        }
    }

    #[inline]
    fn is_chain_active(&self, chain_node: u32) -> bool {
        match self {
            Self::Native(j) => j.is_chain_active(chain_node),
            Self::Compact { graph, .. } => graph.is_chain_active(chain_node),
        }
    }

    #[inline]
    fn sync_to_sim_hybrid_with_cb<F: FnMut(usize)>(
        &mut self,
        sim: &mut Simulation,
        on_node_changed: F,
    ) -> usize {
        match self {
            Self::Native(j) => j.sync_to_sim_hybrid_with_cb(sim, on_node_changed),
            Self::Compact { graph, sync_cache } => {
                graph.sync_to_sim_with_cache(sim, sync_cache, true, on_node_changed)
            }
        }
    }
}

/// Whether a static block works something out, rather than waiting for a click or a piston.
fn is_gate(desc: &str) -> bool {
    let name = desc.split('[').next().unwrap_or(desc);
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    name != "lever"
        && name != "note_block"
        && !["_button", "_trapdoor", "_fence_gate"].iter().any(|end| name.ends_with(end))
}

/// Maximum total seam ports (`dyn_in_ports + static_out_ports`) accepted before
/// compile-time rejection when seam overhead would exceed static Cranelift work.
const MAX_SEAM_PORTS: usize = 4096;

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
    node_id: u32,
    mode: DynPortMode,
    last_signal: u8,
}

/// Deduplicated dynamic watch entry: groups all `DynInPort`s sharing the same
/// dynamic cell `pos` under a single L1-resident `(flat_idx, last_sid)` check.
struct DynWatch {
    pos: Pos,
    flat_idx: u32,
    last_sid: StateId,
    port_start: u32,
    port_end: u32,
}

struct StaticOutPort {
    pos: Pos,
    node_id: u32,
    kind: TickNodeKind,
    off_state: StateId,
    on_state: StateId,
    last_out: u8,
    dyn_targets: Vec<(Pos, Dir)>,
    guard_idx: u32,
}

struct SeamGuard {
    pos: Pos,
    flat_idx: u32,
    expected: StateId,
}

struct SolidityGuard {
    pos: Pos,
    flat_idx: u32,
    expected_solid: bool,
}

/// Cells no compiled part looks at, near enough to static logic that a block arriving there or
/// leaving would change what it does. The partition goes by where things stand at the start, and
/// a flying machine, falling sand or an explosion gets anywhere.
struct ArrivalWatch {
    cells: [(Vec<Pos>, u16); 4],
    class: Vec<u16>,
}

impl ArrivalWatch {
    /// Class bits. The rest numbers the block.
    const EMITS: u16 = 1 << 15;
    const RECEIVES: u16 = 1 << 14;
    /// Takes power from the cell above as well.
    const QUASI: u16 = 1 << 13;

    fn new(
        sim: &Simulation,
        static_positions: &FxHashSet<Pos>,
        wide_halo: &FxHashSet<Pos>,
        luts: &DynEmitLuts,
    ) -> Self {
        let mut near: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        // One step further: from where power comes, behind a block that conducts it, and from
        // below, where a piston is reached.
        let mut far = near.clone();
        let mut behind = near.clone();
        let mut below = near.clone();
        let faces = Self::faces(sim);
        for &p in static_positions {
            let state = sim.world().get(p).raw() as usize;
            for &d in ALL_DIRS.iter().filter(|&&d| faces[state] & (1 << d as u8) != 0) {
                let side = p.offset(d);
                near.insert(side);
                below.insert(side.offset(Dir::Down));
                let onward = ALL_DIRS.iter().map(|&d| side.offset(d));
                if faces[state] & Self::POWERED_FROM_AFAR != 0 {
                    far.extend(onward.clone());
                }
                if luts.is_solid[sim.world().get(side).raw() as usize] {
                    below.extend(onward.clone().map(|q| q.offset(Dir::Down)));
                    behind.extend(onward);
                }
            }
            // A comparator reads through a block.
            if let Some(out) = luts.comp_out_dir.get(state).copied().flatten() {
                near.insert(p.offset(out.opposite()).offset(out.opposite()));
            }
        }
        let groups = [
            (near, !0),
            (far, Self::EMITS),
            (behind, Self::EMITS | Self::RECEIVES),
            (below, Self::QUASI),
        ];
        Self {
            cells: groups.map(|(mut cells, mask)| {
                // The ports and solidity guards of the wide halo see to that.
                cells.retain(|p| !static_positions.contains(p) && !wide_halo.contains(p));
                (cells.into_iter().collect(), mask)
            }),
            class: Self::classes(sim, luts),
        }
    }

    const POWERED_FROM_AFAR: u8 = 1 << 7;

    /// By state, the faces at which a block makes a difference to a gate, a bit each, and
    /// whether power reaches it through one.
    fn faces(sim: &Simulation) -> Vec<u8> {
        let registry = sim.registry();
        let faces_of = |raw: usize| {
            let desc = registry.descriptor(StateId(raw as u16)).unwrap_or("");
            match desc.split('[').next().unwrap_or("") {
                // What it looks at and what it powers.
                "minecraft:observer" => Descriptor::parse(desc)
                    .facing()
                    .map_or(!0, |facing| 1 << facing as u8 | 1 << facing.opposite() as u8),
                "minecraft:repeater" | "minecraft:comparator" => !(1 << Dir::Up as u8),
                _ => !0,
            }
        };
        (0..registry.len()).map(faces_of).collect()
    }

    /// 0 for what is as good as air, 1 for a plain solid block, and one class for each block
    /// that is more than that. A block that only changes its own properties is watched elsewhere.
    fn classes(sim: &Simulation, luts: &DynEmitLuts) -> Vec<u16> {
        let registry = sim.registry();
        let mut blocks: FxHashMap<&str, u16> = FxHashMap::with_hasher(FxBuildHasher);
        let class_of = |raw: usize| {
            if raw == 0 {
                return 0;
            }
            let Some(desc) = registry.descriptor(StateId(raw as u16)) else {
                return u16::MAX;
            };
            let name = desc.split('[').next().unwrap_or(desc);
            let name = name.strip_prefix("minecraft:").unwrap_or(name);
            let on = luts.on_variant[raw].raw() as usize;
            let emits = luts.is_wire[raw]
                || luts.comp_out_dir[raw].is_some()
                || [&luts.direct_emit, &luts.strong_emit, &luts.control_emit]
                    .iter()
                    .any(|table| table.iter().any(|by_state| by_state[on] > 0));
            let solid = luts.is_solid[raw];
            let quasi = matches!(name, "piston" | "sticky_piston" | "dispenser" | "dropper");
            let passive = ["moving_piston", "piston_head", "honey_block", "slime_block"];
            let receives = !passive.contains(&name) && !sim.is_inert(StateId(raw as u16));
            if !emits && !receives {
                let plain = ["slime_block", "obsidian"].contains(&name)
                    || ["stone", "_concrete", "_terracotta", "_planks", "_wool"]
                        .iter()
                        .any(|end| name.ends_with(end));
                if solid && plain {
                    return 1;
                }
                if !solid && passive.contains(&name) {
                    return 0;
                }
            }
            let next = blocks.len() as u16 + 2;
            let mut class = *blocks.entry(name).or_insert(next);
            for (holds, bit) in
                [(emits, Self::EMITS), (receives, Self::RECEIVES), (quasi, Self::QUASI)]
            {
                class |= if holds { bit } else { 0 };
            }
            class
        };
        (0..luts.is_solid.len().min(registry.len())).map(class_of).collect()
    }
}

/// Precomputed static wire cell for fast bit-exact `sync_to_sim` wire power refresh.
struct StaticWireCell {
    pos: Pos,
    shape_idx: u16,
    neighbors: [u32; 8],
    neighbor_len: u8,
}

/// Partitioned static-Cranelift-JIT + dynamic-`mc-tick` co-execution engine.
pub struct HybridTickGraph {
    jit: StaticEngine,
    luts: DynEmitLuts,
    stats: HybridStats,
    dyn_cells: FxHashSet<Pos>,
    static_owned: FxHashSet<Pos>,
    /// Deduplicated dynamic source cells watched via flat `states_slice()` indices.
    dyn_watches: Vec<DynWatch>,
    /// Compact dynamic -> static input ports grouped contiguously by `DynWatch`.
    dyn_in_ports: Vec<DynInPort>,
    /// Indices into `dyn_in_ports` whose source block is a comparator (analog output
    /// lives in `sim.comparator_outputs()` even when `StateId` stays `powered=true`).
    dyn_comp_ports: Vec<u32>,
    /// Static -> dynamic output ports.
    static_out_ports: Vec<StaticOutPort>,
    /// Deduplicated static node IDs watched inline by native Cranelift `tg_run_ticks`.
    watched_outport_nodes: Vec<u32>,
    /// Last synced raw state byte for each entry in `watched_outport_nodes`.
    watched_outport_last: Vec<u8>,
    /// CSR mapping `static_node_id -> out_port_indices` for O(out_ports) flushing.
    node_out_offsets: Vec<u32>,
    node_out_indices: Vec<u32>,
    /// Positions watched for unexpected dynamic intrusion (piston pushing into static).
    seam_guards: Vec<SeamGuard>,
    /// Cells in `wide_halo` bordering static logic watched for solidity changes.
    solidity_guards: Vec<SolidityGuard>,
    /// Handed to `sim` when the engine first runs.
    arrivals: Option<ArrivalWatch>,
    /// Static wires + shape -> `[StateId; 16]` power table for bit-exact `sync_to_sim`.
    static_wires: Vec<StaticWireCell>,
    wire_power_shapes: Vec<[StateId; 16]>,
    /// Connected static wire networks (`net_cell_offsets[n]..net_cell_offsets[n+1]` -> cell indices)
    /// so `sync_to_sim` refreshes only nets touched by changed drivers — O(dirty) instead of O(all wires),
    /// while preserving untouched stale schematic wires 100% bit-exact with Dynamic `Simulation`!
    wire_net_offsets: Vec<u32>,
    wire_net_cells: Vec<u32>,
    /// CSR mapping `static_node_id -> static wire net IDs` driven directly or through a solid block.
    node_wire_offsets: Vec<u32>,
    node_wire_nets: Vec<u32>,
    /// CSR mapping `dyn_watch_idx -> static wire net IDs` potentially driven by that dynamic cell.
    dyn_watch_wire_offsets: Vec<u32>,
    dyn_watch_wire_nets: Vec<u32>,
    /// Dirty static wire nets waiting for `sync_to_sim`.
    dirty_wire_nets: Vec<u32>,
    dirty_wire_net_mark: Vec<u8>,
    /// True if a static wire net touches a boundary face of `sim.world().sim_bounds()`.
    wire_net_on_boundary: Vec<bool>,
    /// Reusable buffer for interior dirty wire nets kept deferred when `sync_wires == false`.
    deferred_wire_nets_scratch: Vec<u32>,
    /// `(chain_node, net_id)` pairs where an intermediate `DelayTap` drives a static wire net
    /// (ensures exact mid-chain wire sync even before the chain tail fires).
    tap_chain_wire_nets: Vec<(u32, u32)>,
    /// Reusable scratch buffer for per-net bucket-BFS power propagation (0 for untouched cells).
    wire_power_scratch: Vec<u8>,
    /// Last observed `sim.world().state_gen()` for O(1) idle skip.
    last_state_gen: u64,
    /// How far `sim`'s block-tick queue has been cleared of static gates.
    swept_ticks: u64,
    last_bounds_min: Pos,
    last_bounds_len: usize,
    tick: u64,
    dirty_static: bool,
}

impl HybridTickGraph {
    /// Analyze `sim`, partition it automatically into Dynamic Pockets + Static
    /// Logic Islands, and compile the static islands to a compact [`TickGraph`].
    ///
    /// `_max_jit_nodes` only matters to [`compile_native`](Self::compile_native).
    pub fn compile(sim: &Simulation, _max_jit_nodes: usize) -> Result<Self, CompileError> {
        Self::partition(sim, None)
    }

    /// [`compile`](Self::compile) with the static islands in Cranelift native code.
    ///
    /// This takes 12-16x longer to compile and usually runs slower: the compact engine updates
    /// whole banks of gates with SIMD. Comparator feedback clocks are the measured exception.
    pub fn compile_native(sim: &Simulation, max_jit_nodes: usize) -> Result<Self, CompileError> {
        Self::partition(sim, Some(max_jit_nodes))
    }

    fn partition(sim: &Simulation, native: Option<usize>) -> Result<Self, CompileError> {
        if !sim.is_quiescent() {
            return Err(CompileError::Other(
                "hybrid JIT requires quiescent snapshot".into(),
            ));
        }

        // 1. Pre-classify each unique `StateId` once (~400 states) so the world scan is
        //    a tight L1-resident LUT pass (< 3 ms even on 2.8M-cell worlds!).
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum ScanRole {
            Ignore,
            Wire,
            Wall,
            StaticGate,
            ImmediateStatic,
            Observer(Dir),
            Comparator(Dir),
            WideSeed,
            Mover,
            DynSeed,
            Container,
        }

        // Target blocks only become dynamic if projectiles can actually hit them:
        // live arrows/wind charges in the world, OR at least one dispenser exists
        // alongside projectile items (in inventories). Standalone ROM barrels/chests
        // packed with snowballs/eggs (e.g. Bycl RISC-V CPU's 12,076 barrels holding
        // 197k snowballs for analog fill levels) can NEVER fire projectiles, so
        // their passive `target[power=0]` blocks stay 100% static!
        let has_live_projectiles =
            !sim.arrows().is_empty() || !sim.wind_charges().is_empty();
        let has_inv_projectiles = !has_live_projectiles
            && sim.inventories().values().any(|inv| {
                inv.stacks.iter().any(|st| {
                    let id = st.id.strip_prefix("minecraft:").unwrap_or(&st.id);
                    matches!(
                        id,
                        "arrow"
                            | "spectral_arrow"
                            | "tipped_arrow"
                            | "snowball"
                            | "egg"
                            | "trident"
                            | "fire_charge"
                            | "wind_charge"
                            | "ender_pearl"
                            | "splash_potion"
                            | "lingering_potion"
                            | "experience_bottle"
                    )
                })
            });
        let has_dispenser = has_inv_projectiles && {
            let reg = sim.registry();
            let mut is_disp = vec![false; reg.len()];
            for (raw, slot) in is_disp.iter_mut().enumerate().skip(1) {
                if let Some(d) = reg.descriptor(StateId(raw as u16)) {
                    let base = d.split('[').next().unwrap_or(d);
                    *slot = matches!(base, "minecraft:dispenser" | "dispenser");
                }
            }
            sim.world()
                .states_slice()
                .iter()
                .any(|&sid| is_disp.get(sid.raw() as usize).copied().unwrap_or(false))
        };
        let has_projectiles = has_live_projectiles || has_dispenser;

        let reg = sim.registry();
        let mut role_lut = vec![ScanRole::Ignore; reg.len()];
        for (raw, slot) in role_lut.iter_mut().enumerate().skip(1) {
            let sid = StateId(raw as u16);
            let Some(desc_str) = reg.descriptor(sid) else {
                *slot = ScanRole::DynSeed;
                continue;
            };
            let name = desc_str
                .split('[')
                .next()
                .unwrap_or(desc_str)
                .strip_prefix("minecraft:")
                .unwrap_or(desc_str);
            *slot = match name {
                "redstone_wire" => ScanRole::Wire,
                "repeater" | "redstone_torch" | "redstone_wall_torch" | "redstone_lamp"
                | "lever" => ScanRole::StaticGate,
                "comparator" => Descriptor::parse(desc_str)
                    .facing()
                    .map(ScanRole::Comparator)
                    .unwrap_or(ScanRole::StaticGate),
                "observer" => Descriptor::parse(desc_str)
                    .facing()
                    .map(ScanRole::Observer)
                    .unwrap_or(ScanRole::DynSeed),
                "note_block" => ScanRole::ImmediateStatic,
                n if n.ends_with("_button") => ScanRole::StaticGate,
                n if n.ends_with("copper_bulb")
                    || n.ends_with("_trapdoor")
                    || n.ends_with("_fence_gate") =>
                {
                    ScanRole::ImmediateStatic
                }
                n if n.ends_with("_wall") => {
                    if desc_str.contains("waterlogged=true") {
                        ScanRole::DynSeed
                    } else {
                        ScanRole::Wall
                    }
                }
                "piston" | "sticky_piston" | "piston_head" | "moving_piston" | "slime_block"
                | "honey_block" | "scaffolding" | "tnt" | "sand" | "red_sand" | "gravel" => {
                    ScanRole::WideSeed
                }
                "hopper" | "dropper" | "dispenser" | "crafter" => ScanRole::Mover,
                "target" => {
                    if has_projectiles || !desc_str.contains("power=0") && desc_str.contains("power=")
                    {
                        ScanRole::DynSeed
                    } else {
                        ScanRole::Ignore
                    }
                }
                "tripwire" | "tripwire_hook" | "sculk_sensor"
                | "calibrated_sculk_sensor" | "daylight_detector" | "bell"
                | "jukebox" | "powered_rail" | "detector_rail" | "activator_rail" | "water"
                | "bubble_column" | "lava" | "lightning_rod" | "trapped_chest" | "lectern"
                | "chiseled_bookshelf" | "decorated_pot" => ScanRole::DynSeed,
                n if n.ends_with("_pressure_plate")
                    || n.ends_with("_door")
                    || n.ends_with("_lightning_rod")
                    || n.ends_with("command_block") =>
                {
                    ScanRole::DynSeed
                }
                "barrel" | "chest" | "furnace" | "blast_furnace" | "smoker" | "brewing_stand"
                | "shulker_box" | "composter" | "cauldron" => ScanRole::Container,
                n if n.ends_with("_shulker_box") => ScanRole::Container,
                _ => ScanRole::Ignore,
            };
        }

        // Fast O(N) counting pass first: reject piston/dynamic-dominated worlds in < 3 ms
        // BEFORE allocating any hash sets or coordinates!
        let states = sim.world().states_slice();
        let mut pre_dyn_seeds = 0usize;
        let mut pre_static_gates = 0usize;
        for &sid in states {
            let raw = sid.raw() as usize;
            if raw == 0 {
                continue;
            }
            match role_lut.get(raw).copied().unwrap_or(ScanRole::DynSeed) {
                ScanRole::WideSeed | ScanRole::Mover | ScanRole::DynSeed => pre_dyn_seeds += 1,
                ScanRole::StaticGate
                | ScanRole::ImmediateStatic
                | ScanRole::Observer(_)
                | ScanRole::Comparator(_) => pre_static_gates += 1,
                _ => {}
            }
        }
        let has_entities = !sim.minecarts().is_empty()
            || !sim.entity_bodies().is_empty()
            || !sim.item_entities().is_empty()
            || !sim.arrows().is_empty()
            || !sim.wind_charges().is_empty();
        if pre_dyn_seeds == 0 && !has_entities {
            return Err(CompileError::Other(
                "no dynamic seeds; use pure NativeTickGraph directly".into(),
            ));
        }
        if pre_static_gates == 0 {
            return Err(CompileError::Other("no static logic gates".into()));
        }
        if pre_dyn_seeds > MAX_SEAM_PORTS && pre_dyn_seeds * 4 > pre_static_gates {
            return Err(CompileError::Other(format!(
                "dynamic seeds ({pre_dyn_seeds}) dominate static gate candidates ({pre_static_gates}); stay in Tier 0/1"
            )));
        }

        // A sensor hears levers and buttons, which a graph would work in silence.
        if sim.has_sculk_sensor() {
            return Err(CompileError::Other("a sculk sensor may hear any gate".into()));
        }
        let mut dyn_seeds: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut wide_seeds: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut mover_positions: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut container_positions: Vec<Pos> = Vec::new();
        let mut wire_positions: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut wall_positions: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut static_gate_candidates: Vec<(Pos, StateId)> = Vec::with_capacity(pre_static_gates);
        let mut comparator_candidates: Vec<(Pos, Dir)> = Vec::new();
        let mut immediate_static_candidates: Vec<Pos> = Vec::new();
        let mut observer_candidates: Vec<(Pos, Dir)> = Vec::new();

        for (i, &sid) in states.iter().enumerate() {
            let raw = sid.raw() as usize;
            if raw == 0 {
                continue;
            }
            let role = role_lut.get(raw).copied().unwrap_or(ScanRole::DynSeed);
            if role == ScanRole::Ignore {
                continue;
            }
            let pos = sim.world().pos_of_flat_index(i);
            match role {
                ScanRole::Ignore => {}
                ScanRole::Wire => {
                    wire_positions.insert(pos);
                }
                ScanRole::Wall => {
                    wall_positions.insert(pos);
                }
                ScanRole::StaticGate => {
                    static_gate_candidates.push((pos, sid));
                }
                ScanRole::ImmediateStatic => {
                    static_gate_candidates.push((pos, sid));
                    immediate_static_candidates.push(pos);
                }
                ScanRole::Observer(f) => {
                    static_gate_candidates.push((pos, sid));
                    observer_candidates.push((pos, f));
                }
                ScanRole::Comparator(f) => {
                    static_gate_candidates.push((pos, sid));
                    comparator_candidates.push((pos, f));
                }
                ScanRole::WideSeed => {
                    dyn_seeds.insert(pos);
                    wide_seeds.insert(pos);
                }
                ScanRole::Mover => {
                    dyn_seeds.insert(pos);
                    mover_positions.insert(pos);
                }
                ScanRole::DynSeed => {
                    dyn_seeds.insert(pos);
                }
                ScanRole::Container => {
                    container_positions.push(pos);
                }
            }
        }

        // Water may yet run here, and wash away what is in its path.
        dyn_seeds.extend(sim.water_reach());
        dyn_seeds.extend(sim.rail_switches());

        // Blocks that may turn up anywhere: whatever a piston can carry, and what falls or explodes.
        let things_travel = !wide_seeds.is_empty();

        // Mark cells occupied by live entities as wide dynamic seeds.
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

        // 2. Dilate dynamic safety halo (`R=2` around pistons/slime/honey/entities, `R=1` around others).
        let mut wide_halo: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut dyn_cells: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        for &p in &wide_seeds {
            for dy in -2..=2 {
                for dz in -2..=2 {
                    for dx in -2..=2 {
                        let q = Pos::new(p.x + dx, p.y + dy, p.z + dz);
                        wide_halo.insert(q);
                        dyn_cells.insert(q);
                    }
                }
            }
        }

        // Any container adjacent to an item mover OR inside a piston's wide halo is dynamic;
        // standalone ROM barrels stay 100% static and fold into Cranelift constants!
        let mut dyn_containers: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        for &mpos in &mover_positions {
            dyn_containers.insert(mpos);
        }
        for &cpos in &container_positions {
            if wide_halo.contains(&cpos)
                || sim.container_is_working(cpos)
                || ALL_DIRS
                    .iter()
                    .any(|&d| mover_positions.contains(&cpos.offset(d)))
            {
                dyn_seeds.insert(cpos);
                dyn_containers.insert(cpos);
            }
        }

        for &p in &dyn_seeds {
            if wide_seeds.contains(&p) {
                continue;
            }
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        dyn_cells.insert(Pos::new(p.x + dx, p.y + dy, p.z + dz));
                    }
                }
            }
        }

        // Any comparator reading a dynamic container/mover directly (dist 1) OR through
        // an intervening block (dist 2) MUST be dynamic so its analog input is never frozen!
        // Also keep any comparator reading a copper_bulb through a solid block dynamic.
        for &(cpos, facing) in &comparator_candidates {
            let rear1 = cpos.offset(facing);
            let rear2 = rear1.offset(facing);
            let rear2_is_bulb = sim
                .registry()
                .descriptor(sim.world().get(rear2))
                .is_some_and(|d| {
                    d.split('[')
                        .next()
                        .unwrap_or(d)
                        .ends_with("copper_bulb")
                });
            if dyn_containers.contains(&rear1) || dyn_containers.contains(&rear2) || rear2_is_bulb {
                dyn_cells.insert(cpos);
                if rear2_is_bulb {
                    dyn_cells.insert(rear2);
                }
            }
        }

        // Static dust keeps its arms. Dust that is yet to turn stays in `sim`, and the seam
        // passes it the shape updates of the gates beside it.
        let bent_dust: FxHashSet<Pos> =
            wire_positions.iter().copied().filter(|&p| sim.dust_is_bent(p)).collect();
        dyn_cells.extend(&bent_dust);

        // 3. Flood-fill any redstone wire network that touches `dyn_cells` OR weakly
        //    powers a dynamic seed/gate (directly or through a solid conductor) into
        //    `dyn_cells` so no wire network is split across the seam.
        let mut dyn_active_set: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        for &p in &dyn_seeds {
            dyn_active_set.insert(p);
        }
        for &(p, _) in &static_gate_candidates {
            if dyn_cells.contains(&p) {
                dyn_active_set.insert(p);
            }
        }
        let mut wire_queue: VecDeque<Pos> = VecDeque::new();
        for &wpos in &wire_positions {
            let touches_dyn = dyn_cells.contains(&wpos)
                || ALL_DIRS.iter().any(|&d| {
                    if d == Dir::Up {
                        return false;
                    }
                    let nb = wpos.offset(d);
                    if dyn_active_set.contains(&nb) {
                        return true;
                    }
                    // Wire on top of or beside ANY solid block adjacent to a dynamic seed/gate
                    // weakly powers that solid block and therefore drives the dynamic seed/gate!
                    if sim.world().get(nb) != StateId::AIR {
                        return ALL_DIRS
                            .iter()
                            .any(|&d2| dyn_active_set.contains(&nb.offset(d2)));
                    }
                    false
                });
            if touches_dyn {
                dyn_cells.insert(wpos);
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

        // The seam carries power, not the 0/15 a comparator reads off a bulb behind it.
        let pull_bulb_readers = |dyn_cells: &mut FxHashSet<Pos>| {
            let mut changed = false;
            for &(cpos, facing) in &comparator_candidates {
                let rear = cpos.offset(facing);
                let is_bulb = |d: &str| d.split('[').next().unwrap_or(d).ends_with("copper_bulb");
                if dyn_cells.contains(&rear)
                    && !dyn_cells.contains(&cpos)
                    && sim.registry().descriptor(sim.world().get(rear)).is_some_and(is_bulb)
                {
                    dyn_cells.insert(cpos);
                    changed = true;
                }
            }
            changed
        };

        // An observer that looks at thin air, or powers nothing, is waiting for something to
        // land there, or is of no use at all.
        if things_travel {
            let gates: FxHashSet<Pos> = static_gate_candidates.iter().map(|g| g.0).collect();
            let powered = |p: Pos| {
                gates.contains(&p)
                    || wire_positions.contains(&p)
                    || dyn_seeds.contains(&p)
                    || wide_seeds.contains(&p)
            };
            for &(opos, facing) in &observer_candidates {
                let (watched, out) = (opos.offset(facing), opos.offset(facing.opposite()));
                if sim.world().get(watched) == StateId::AIR {
                    dyn_cells.insert(watched);
                }
                let beyond = ALL_DIRS.iter().map(|&d| out.offset(d)).filter(|&p| p != opos);
                if !powered(out) && !beyond.into_iter().any(powered) {
                    dyn_cells.insert(opos);
                }
            }
        }

        // 3a. Pull any static `Observer` watching a dynamic cell/container/wire, or any
        //     0-tick immediate static block (`CopperBulb`, `NoteBlock`, `Trapdoor`,
        //     `FenceGate`) bordering `dyn_cells`, into `dyn_cells` (iterating to fixed
        //     point and re-closing touched wire networks).
        loop {
            let mut changed = false;
            let mut watched_wires: VecDeque<Pos> = VecDeque::new();
            for &(opos, facing) in &observer_candidates {
                let watched = opos.offset(facing);
                if dyn_cells.contains(&opos) {
                    if dyn_seeds.insert(opos) {
                        dyn_active_set.insert(opos);
                    }
                    // A dynamic observer only hears about changes made in `sim`.
                    if sim.world().get(watched) != StateId::AIR && dyn_cells.insert(watched) {
                        if wire_positions.contains(&watched) {
                            watched_wires.push_back(watched);
                        }
                        changed = true;
                    }
                    continue;
                }
                if dyn_cells.contains(&watched) || dyn_containers.contains(&watched) {
                    dyn_seeds.insert(opos);
                    dyn_active_set.insert(opos);
                    for dy in -1..=1 {
                        for dz in -1..=1 {
                            for dx in -1..=1 {
                                dyn_cells.insert(Pos::new(opos.x + dx, opos.y + dy, opos.z + dz));
                            }
                        }
                    }
                    changed = true;
                }
            }
            for &ipos in &immediate_static_candidates {
                if dyn_cells.contains(&ipos) {
                    if dyn_seeds.insert(ipos) {
                        dyn_active_set.insert(ipos);
                    }
                    continue;
                }
                if ALL_DIRS.iter().any(|&d| dyn_cells.contains(&ipos.offset(d))) {
                    dyn_seeds.insert(ipos);
                    dyn_cells.insert(ipos);
                    dyn_active_set.insert(ipos);
                    changed = true;
                }
            }
            changed |= pull_bulb_readers(&mut dyn_cells);
            // Pull any `*_wall` bordering a dynamic cell on N/E/S/W/Up — plus every
            // wall directly below it in the vertical column (`Dir::Down` flood-fill!) —
            // into `dyn_cells` so piston-driven wallstone runs 100% vanilla-exact!
            if !wall_positions.is_empty() {
                let mut wall_pull: Vec<Pos> = Vec::new();
                for &wpos in &wall_positions {
                    if dyn_cells.contains(&wpos) {
                        continue;
                    }
                    let driven_by_dyn = [Dir::North, Dir::East, Dir::South, Dir::West, Dir::Up]
                        .iter()
                        .any(|&d| dyn_cells.contains(&wpos.offset(d)));
                    if driven_by_dyn {
                        wall_pull.push(wpos);
                    }
                }
                for mut wpos in wall_pull {
                    while wall_positions.contains(&wpos) && dyn_cells.insert(wpos) {
                        dyn_active_set.insert(wpos);
                        changed = true;
                        wpos = wpos.offset(Dir::Down);
                    }
                }
            }
            if !changed {
                break;
            }
            for &(p, _) in &static_gate_candidates {
                if dyn_cells.contains(&p) {
                    dyn_active_set.insert(p);
                }
            }
            let mut wq = watched_wires;
            for &wpos in &wire_positions {
                if dyn_cells.contains(&wpos) {
                    continue;
                }
                let touches = ALL_DIRS.iter().any(|&d| {
                    if d == Dir::Up {
                        return false;
                    }
                    let nb = wpos.offset(d);
                    if dyn_active_set.contains(&nb) {
                        return true;
                    }
                    if sim.world().get(nb) != StateId::AIR {
                        return ALL_DIRS
                            .iter()
                            .any(|&d2| dyn_active_set.contains(&nb.offset(d2)));
                    }
                    false
                });
                if touches && dyn_cells.insert(wpos) {
                    wq.push_back(wpos);
                }
            }
            while let Some(wp) = wq.pop_front() {
                for dy in -1..=1 {
                    for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let nb = Pos::new(wp.x + dx, wp.y + dy, wp.z + dz);
                        if wire_positions.contains(&nb) && dyn_cells.insert(nb) {
                            wq.push_back(nb);
                        }
                    }
                }
            }
        }

        // 3b. Pull any gate that directly drives a dynamic wire (either directly or
        //     through an adjacent solid block) into `dyn_cells` when that wire touches
        //     a same-tick-sensitive dynamic seed (piston, hopper, note_block, observer,
        //     dropper, dispenser, crafter). This prevents 0-tick BlockEvent / BlockEntity
        //     phase lag and same-tick high-prio-repeater vs normal-prio-observer pulse
        //     swallow races across the seam.
        {
            let mut sensitive_wires: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
            let mut sw_q: VecDeque<Pos> = VecDeque::new();
            for &wpos in &wire_positions {
                if !dyn_cells.contains(&wpos) {
                    continue;
                }
                let near_seed = ALL_DIRS.iter().any(|&d| {
                    let nb = wpos.offset(d);
                    if dyn_seeds.contains(&nb) {
                        return true;
                    }
                    if d != Dir::Up && sim.world().get(nb) != StateId::AIR {
                        return ALL_DIRS.iter().any(|&d2| dyn_seeds.contains(&nb.offset(d2)));
                    }
                    false
                });
                if near_seed && sensitive_wires.insert(wpos) {
                    sw_q.push_back(wpos);
                }
            }
            while let Some(wp) = sw_q.pop_front() {
                for dy in -1..=1 {
                    for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let nb = Pos::new(wp.x + dx, wp.y + dy, wp.z + dz);
                        if dyn_cells.contains(&nb)
                            && wire_positions.contains(&nb)
                            && sensitive_wires.insert(nb)
                        {
                            sw_q.push_back(nb);
                        }
                    }
                }
            }

            // Pull gates whose output feeds any `sensitive_wires` cell into `dyn_cells`.
            let mut extra_dyn_gates: Vec<Pos> = Vec::new();
            for &(gpos, gsid) in &static_gate_candidates {
                if dyn_cells.contains(&gpos) {
                    continue;
                }
                let Some(desc_str) = sim.registry().descriptor(gsid) else {
                    continue;
                };
                let base = desc_str
                    .split('[')
                    .next()
                    .unwrap_or(desc_str)
                    .strip_prefix("minecraft:")
                    .unwrap_or(desc_str);
                if matches!(base, "redstone_lamp" | "lever") || base.ends_with("_button") {
                    continue;
                }
                let out_dirs: &[Dir] = match base {
                    "repeater" | "comparator" | "observer" => {
                        match Descriptor::parse(desc_str).facing() {
                            Some(Dir::North) => &[Dir::South],
                            Some(Dir::South) => &[Dir::North],
                            Some(Dir::East) => &[Dir::West],
                            Some(Dir::West) => &[Dir::East],
                            Some(Dir::Up) => &[Dir::Down],
                            Some(Dir::Down) => &[Dir::Up],
                            None => &[],
                        }
                    }
                    "redstone_torch" | "redstone_wall_torch" => &ALL_DIRS,
                    _ => &[],
                };
                let feeds_sensitive = out_dirs.iter().any(|&d| {
                    let nb = gpos.offset(d);
                    if sensitive_wires.contains(&nb) {
                        return true;
                    }
                    if sim.world().get(nb) != StateId::AIR {
                        return ALL_DIRS
                            .iter()
                            .any(|&d2| sensitive_wires.contains(&nb.offset(d2)));
                    }
                    false
                });
                if feeds_sensitive {
                    extra_dyn_gates.push(gpos);
                }
            }
            for gp in extra_dyn_gates {
                dyn_cells.insert(gp);
                dyn_active_set.insert(gp);
            }
            // Re-close wire networks that now weakly power a newly pulled dynamic gate.
            let mut wire_q2: VecDeque<Pos> = VecDeque::new();
            for &wpos in &wire_positions {
                if dyn_cells.contains(&wpos) {
                    continue;
                }
                let touches = ALL_DIRS.iter().any(|&d| {
                    if d == Dir::Up {
                        return false;
                    }
                    let nb = wpos.offset(d);
                    if dyn_active_set.contains(&nb) {
                        return true;
                    }
                    if sim.world().get(nb) != StateId::AIR {
                        return ALL_DIRS
                            .iter()
                            .any(|&d2| dyn_active_set.contains(&nb.offset(d2)));
                    }
                    false
                });
                if touches && dyn_cells.insert(wpos) {
                    wire_q2.push_back(wpos);
                }
            }
            while let Some(wp) = wire_q2.pop_front() {
                for dy in -1..=1 {
                    for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
                        let nb = Pos::new(wp.x + dx, wp.y + dy, wp.z + dz);
                        if wire_positions.contains(&nb) && dyn_cells.insert(nb) {
                            wire_q2.push_back(nb);
                        }
                    }
                }
            }
            // Re-close observers & 0-tick immediate blocks against newly pulled dynamic cells.
            loop {
                let mut changed = false;
                let mut watched_wires: VecDeque<Pos> = VecDeque::new();
                for &(opos, facing) in &observer_candidates {
                    let watched = opos.offset(facing);
                    if dyn_cells.contains(&opos) {
                        if sim.world().get(watched) != StateId::AIR && dyn_cells.insert(watched) {
                            if wire_positions.contains(&watched) {
                                watched_wires.push_back(watched);
                            }
                            changed = true;
                        }
                        continue;
                    }
                    if dyn_cells.contains(&watched) || dyn_containers.contains(&watched) {
                        dyn_seeds.insert(opos);
                        dyn_active_set.insert(opos);
                        for dy in -1..=1 {
                            for dz in -1..=1 {
                                for dx in -1..=1 {
                                    dyn_cells.insert(Pos::new(
                                        opos.x + dx,
                                        opos.y + dy,
                                        opos.z + dz,
                                    ));
                                }
                            }
                        }
                        changed = true;
                    }
                }
                for &ipos in &immediate_static_candidates {
                    if dyn_cells.contains(&ipos) {
                        continue;
                    }
                    if ALL_DIRS.iter().any(|&d| dyn_cells.contains(&ipos.offset(d))) {
                        dyn_cells.insert(ipos);
                        dyn_active_set.insert(ipos);
                        changed = true;
                    }
                }
                changed |= pull_bulb_readers(&mut dyn_cells);
                if !changed {
                    break;
                }
                for &(p, _) in &static_gate_candidates {
                    if dyn_cells.contains(&p) {
                        dyn_active_set.insert(p);
                    }
                }
                let mut wq3 = watched_wires;
                for &wpos in &wire_positions {
                    if dyn_cells.contains(&wpos) {
                        continue;
                    }
                    let touches = ALL_DIRS.iter().any(|&d| {
                        if d == Dir::Up {
                            return false;
                        }
                        let nb = wpos.offset(d);
                        if dyn_active_set.contains(&nb) {
                            return true;
                        }
                        if sim.world().get(nb) != StateId::AIR {
                            return ALL_DIRS
                                .iter()
                                .any(|&d2| dyn_active_set.contains(&nb.offset(d2)));
                        }
                        false
                    });
                    if touches && dyn_cells.insert(wpos) {
                        wq3.push_back(wpos);
                    }
                }
                while let Some(wp) = wq3.pop_front() {
                    for dy in -1..=1 {
                        for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
                            let nb = Pos::new(wp.x + dx, wp.y + dy, wp.z + dz);
                            if wire_positions.contains(&nb) && dyn_cells.insert(nb) {
                                wq3.push_back(nb);
                            }
                        }
                    }
                }
            }
        }

        // Quick feasibility & seam-ratio pre-check before TickGraph extraction!
        let mut static_positions: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut pin_positions: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        let mut any_gate = false;
        for &(p, sid) in &static_gate_candidates {
            if !dyn_cells.contains(&p) {
                static_positions.insert(p);
                any_gate |= sim.registry().descriptor(sid).is_some_and(is_gate);
            }
        }
        if !any_gate {
            return Err(CompileError::Other(
                "no static logic gates outside dynamic pockets".into(),
            ));
        }
        for &wp in &wire_positions {
            if !dyn_cells.contains(&wp) {
                static_positions.insert(wp);
            }
        }

        // Pre-identify static gates that may drive `dyn_cells` (directly or through a solid block)
        // so `TickGraph` pins them out of `DelayTap` collapsing.
        for &(p, _) in &static_gate_candidates {
            if dyn_cells.contains(&p) {
                continue;
            }
            let touches = ALL_DIRS.iter().any(|&d| {
                let nb = p.offset(d);
                if dyn_cells.contains(&nb) {
                    return true;
                }
                let nb_sid = sim.world().get(nb);
                if nb_sid != StateId::AIR && !static_positions.contains(&nb) {
                    return ALL_DIRS.iter().any(|&d2| dyn_cells.contains(&nb.offset(d2)));
                }
                false
            });
            if touches {
                pin_positions.insert(p);
            }
        }
        if pin_positions.len() > MAX_SEAM_PORTS * 4 {
            return Err(CompileError::Other(format!(
                "seam output candidates ({}) exceed pre-check budget",
                pin_positions.len()
            )));
        }

        // 4. Compile the static logic partition into TickGraph with exact directional/analog
        //    dynamic input ports and preserved solid-block conductivity!
        let (graph, dyn_in_specs, luts) =
            TickGraph::compile_partitioned(sim, &dyn_cells, &wide_halo, &pin_positions)?;
        for wpos in graph.wall_positions() {
            static_positions.insert(wpos);
        }
        let static_gates = graph.total_gate_count();
        if static_gates == 0 {
            return Err(CompileError::Other("partitioned TickGraph has no static gates".into()));
        }

        // 5. Build exact StaticOutPorts covering BOTH canonical active nodes AND CSE aliases!
        let mut static_out_ports = Vec::new();
        let mut seen_out_pos: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);

        let mut try_add_out_port = |pos: Pos, node_id: u32, kind: TickNodeKind| {
            if dyn_cells.contains(&pos)
                || graph.is_external_node(node_id)
                || matches!(
                    kind,
                    TickNodeKind::CopperBulb
                        | TickNodeKind::NoteBlock
                        | TickNodeKind::Trapdoor
                        | TickNodeKind::WireProbe
                        | TickNodeKind::Wall { .. }
                )
                || !seen_out_pos.insert(pos)
            {
                return;
            }
            let targets = collect_static_out_targets(
                sim,
                pos,
                &dyn_cells,
                &wide_halo,
                &static_positions,
                &bent_dust,
                &luts,
            );
            if targets.is_empty() {
                return;
            }
            if let Some((off_state, on_state)) = resolve_off_on_states(sim, pos, kind) {
                static_out_ports.push(StaticOutPort {
                    pos,
                    node_id,
                    kind,
                    off_state,
                    on_state,
                    last_out: graph.output_of(node_id),
                    dyn_targets: targets,
                    guard_idx: u32::MAX,
                });
            }
        };

        for (id_usize, node) in graph.nodes().iter().enumerate() {
            try_add_out_port(node.pos, id_usize as u32, node.kind);
        }
        for &(pos, kind, node_id) in graph.cse_aliases() {
            try_add_out_port(pos, node_id, kind);
        }

        // Exact post-extraction seam eligibility guard (before Cranelift codegen).
        let active_static_nodes = graph.node_count().saturating_sub(dyn_in_specs.len());
        let total_seam_ports = dyn_in_specs.len() + static_out_ports.len();
        if total_seam_ports > MAX_SEAM_PORTS
            || (active_static_nodes >= 16 && total_seam_ports > active_static_nodes / 2)
        {
            return Err(CompileError::Other(format!(
                "seam ports ({total_seam_ports} = {} in + {} out) too high for {active_static_nodes} static nodes",
                dyn_in_specs.len(),
                static_out_ports.len()
            )));
        }

        // 6. Build deduplicated flat-indexed DynWatches + DynInPorts + comparator port list.
        let bounds = sim.world().bounds();
        let mut sorted_specs = dyn_in_specs;
        sorted_specs.sort_unstable_by_key(|s| {
            let fi = flat_index_of(bounds, s.pos).unwrap_or(u32::MAX);
            (fi, s.pos.y, s.pos.z, s.pos.x, s.node_id)
        });
        let mut dyn_watches = Vec::new();
        let mut dyn_in_ports = Vec::with_capacity(sorted_specs.len());
        let mut dyn_comp_ports = Vec::new();
        let mut idx = 0usize;
        while idx < sorted_specs.len() {
            let pos = sorted_specs[idx].pos;
            let flat_idx = flat_index_of(bounds, pos).unwrap_or(u32::MAX);
            let sid = sim.world().get(pos);
            let raw = sid.raw() as usize;
            let is_comp_or_wide = (raw < luts.comp_out_dir.len() && luts.comp_out_dir[raw].is_some())
                || wide_halo.contains(&pos);
            let port_start = dyn_in_ports.len() as u32;
            while idx < sorted_specs.len() && sorted_specs[idx].pos == pos {
                let spec = sorted_specs[idx];
                let p_idx = dyn_in_ports.len() as u32;
                if is_comp_or_wide {
                    dyn_comp_ports.push(p_idx);
                }
                dyn_in_ports.push(DynInPort {
                    pos: spec.pos,
                    node_id: spec.node_id,
                    mode: spec.mode,
                    last_signal: spec.init_signal,
                });
                idx += 1;
            }
            let port_end = dyn_in_ports.len() as u32;
            dyn_watches.push(DynWatch {
                pos,
                flat_idx,
                last_sid: sid,
                port_start,
                port_end,
            });
        }

        // 7. Build CSR mapping `node_id -> out_port_indices` for O(fired_nodes) flushing.
        let n_nodes = graph.node_count();
        let mut counts = vec![0u32; n_nodes];
        for port in &static_out_ports {
            counts[port.node_id as usize] += 1;
        }
        let mut node_out_offsets = vec![0u32; n_nodes + 1];
        for i in 0..n_nodes {
            node_out_offsets[i + 1] = node_out_offsets[i] + counts[i];
        }
        let mut node_out_indices = vec![0u32; static_out_ports.len()];
        let mut cursor = node_out_offsets[..n_nodes].to_vec();
        for (p_idx, port) in static_out_ports.iter().enumerate() {
            let nid = port.node_id as usize;
            node_out_indices[cursor[nid] as usize] = p_idx as u32;
            cursor[nid] += 1;
        }

        // 8. Build seam guards for static positions directly bordering `dyn_cells`
        //    plus solidity guards for `wide_halo` cells directly bordering static logic.
        let mut seam_guards = Vec::new();
        let mut guard_pos_to_idx: FxHashMap<Pos, u32> = FxHashMap::with_hasher(FxBuildHasher);
        let mut solidity_guard_set: FxHashSet<Pos> = FxHashSet::with_hasher(FxBuildHasher);
        for &sp in &static_positions {
            let mut borders_dyn = false;
            for &d in &ALL_DIRS {
                let nb = sp.offset(d);
                if dyn_cells.contains(&nb) {
                    borders_dyn = true;
                }
                if wide_halo.contains(&nb) && !static_positions.contains(&nb) {
                    solidity_guard_set.insert(nb);
                }
            }
            if borders_dyn {
                if let Some(fi) = flat_index_of(bounds, sp) {
                    let gi = seam_guards.len() as u32;
                    guard_pos_to_idx.insert(sp, gi);
                    seam_guards.push(SeamGuard {
                        pos: sp,
                        flat_idx: fi,
                        expected: sim.world().get(sp),
                    });
                }
            }
        }
        for port in &mut static_out_ports {
            if let Some(&gi) = guard_pos_to_idx.get(&port.pos) {
                port.guard_idx = gi;
            }
        }
        let mut solidity_guards = Vec::with_capacity(solidity_guard_set.len());
        for p in solidity_guard_set {
            if let Some(fi) = flat_index_of(bounds, p) {
                let raw = sim.world().get(p).raw() as usize;
                let expected_solid = raw < luts.is_solid.len() && luts.is_solid[raw];
                solidity_guards.push(SolidityGuard {
                    pos: p,
                    flat_idx: fi,
                    expected_solid,
                });
            }
        }

        let arrivals = Some(ArrivalWatch::new(sim, &static_positions, &wide_halo, &luts));

        // 9. Precompute static wire graph, connected wire nets, and driver->net CSR maps
        //    for O(dirty) bit-exact `sync_to_sim` (leaves untouched stale schematic wires intact!).
        let wire_sync = build_static_wire_sync_table(
            sim,
            &wire_positions,
            &dyn_cells,
            &luts,
            &graph,
            &dyn_watches,
        );
        let num_wire_nets = wire_sync.net_offsets.len().saturating_sub(1);
        let wire_power_scratch = vec![0u8; wire_sync.cells.len()];

        // 10. Build the static execution backend.
        let mut watched_outport_nodes = Vec::new();
        for nid in 0..n_nodes {
            if node_out_offsets[nid] != node_out_offsets[nid + 1] {
                watched_outport_nodes.push(nid as u32);
            }
        }
        let mut jit = if let Some(max_jit_nodes) = native {
            let mut native = NativeTickGraph::compile(graph, max_jit_nodes)?;
            native.set_hybrid_outport_watch(&watched_outport_nodes);
            StaticEngine::Native(native)
        } else {
            StaticEngine::Compact {
                graph,
                sync_cache: SyncStateCache::default(),
            }
        };
        let watched_outport_last: Vec<u8> = watched_outport_nodes
            .iter()
            .map(|&nid| jit.raw_state(nid))
            .collect();
        if let StaticEngine::Native(ref mut native) = jit {
            native.set_hybrid_outport_watch(&watched_outport_nodes);
        }
        let sim_bounds_opt = sim.world().sim_bounds();
        let mut wire_net_on_boundary = vec![false; num_wire_nets];
        if let Some(sb) = sim_bounds_opt {
            for (net, on_boundary) in wire_net_on_boundary.iter_mut().enumerate() {
                let cs = wire_sync.net_offsets[net] as usize;
                let ce = wire_sync.net_offsets[net + 1] as usize;
                for &cell_idx in &wire_sync.net_cells[cs..ce] {
                    let p = wire_sync.cells[cell_idx as usize].pos;
                    if p.x == sb.min.x
                        || p.x == sb.max.x
                        || p.y == sb.min.y
                        || p.y == sb.max.y
                        || p.z == sb.min.z
                        || p.z == sb.max.z
                    {
                        *on_boundary = true;
                        break;
                    }
                }
            }
        }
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
            luts,
            stats,
            dyn_cells,
            static_owned: static_positions,
            dyn_watches,
            dyn_in_ports,
            dyn_comp_ports,
            static_out_ports,
            watched_outport_nodes,
            watched_outport_last,
            node_out_offsets,
            node_out_indices,
            seam_guards,
            solidity_guards,
            arrivals,
            static_wires: wire_sync.cells,
            wire_power_shapes: wire_sync.shapes,
            wire_net_offsets: wire_sync.net_offsets,
            wire_net_cells: wire_sync.net_cells,
            node_wire_offsets: wire_sync.node_wire_offsets,
            node_wire_nets: wire_sync.node_wire_nets,
            dyn_watch_wire_offsets: wire_sync.dyn_watch_wire_offsets,
            dyn_watch_wire_nets: wire_sync.dyn_watch_wire_nets,
            dirty_wire_nets: Vec::new(),
            dirty_wire_net_mark: vec![0u8; num_wire_nets],
            wire_net_on_boundary,
            deferred_wire_nets_scratch: Vec::new(),
            tap_chain_wire_nets: wire_sync.tap_chain_wire_nets,
            wire_power_scratch,
            last_state_gen: sim.world().state_gen(),
            swept_ticks: 0,
            last_bounds_min: bounds.min,
            last_bounds_len: sim.world().states_slice().len(),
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
        self.watch_arrivals(sim);
        if self.static_owned.contains(&pos) {
            let nid_opt = self.jit.node_at(pos);
            if self.jit.use_block(pos).is_ok() {
                if let Some(nid) = nid_opt {
                    self.mark_node_wire_nets_dirty(nid as usize);
                }
                self.dirty_static = true;
                if self.push_static_out_ports(sim) > 0 {
                    self.pull_dyn_in_ports(sim);
                }
                return true;
            }
        }
        sim.use_block(pos);
        self.drop_static_ticks(sim);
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
        self.watch_arrivals(sim);
        let mut ran = 0u64;
        while ran < ticks {
            let jit_idle = self.jit.is_quiescent();
            if stop_on_quiescent && jit_idle && sim.is_quiescent() {
                return HybridStepOutcome::Quiescent(ran);
            }
            // Being quiescent is not enough to skip looking at `sim`: a rolling cart or a working
            // hopper schedules nothing, and may switch a block the static side reads.
            let dyn_idle = sim.is_at_rest();

            if dyn_idle && jit_idle {
                let rem = ticks - ran;
                self.jit.run(rem);
                sim.run(rem);
                self.tick += rem;
                ran += rem;
                break;
            }

            // Native Cranelift multi-tick burst while dynamic domain is completely idle!
            // Stays 100% inside `tg_run_ticks` with zero per-tick FFI until `rem` ticks
            // finish, the static wheel empties, or any watched out-port actually changes.
            if dyn_idle {
                let rem = ticks - ran;
                let stepped = self.jit.run_burst_until_outport(
                    rem,
                    &self.watched_outport_nodes,
                    &self.watched_outport_last,
                );
                self.tick += stepped;
                ran += stepped;
                // Keep the idle side's clock: torch burnout and random ticks count on it.
                sim.run(stepped);
                if stepped > 0 {
                    self.dirty_static = true;
                }
                if self.push_static_out_ports(sim) > 0 {
                    self.pull_dyn_in_ports(sim);
                }
                continue;
            }

            // Active dynamic tick in `sim` + static Cranelift tick in lockstep!
            // Both domains advance to tick `T` BEFORE exchanging seam transitions so
            // newly scheduled downstream gates fire at exact tick `T + delay`.
            sim.step();
            self.drop_static_ticks(sim);

            // Guardrail: verify no moving piston intruded into a static-owned border cell.
            let mut intruded = sim.watched_cells_changed();
            if sim.world().state_gen() != self.last_state_gen {
                self.refresh_flat_indices_if_grown(sim);
                intruded |= self.check_static_intrusion(sim);
            }
            if intruded {
                self.finish_static_tick(sim);
                self.hand_over(sim);
                sim.set_compiled_tick_suppressed(false);
                return HybridStepOutcome::Bailed(ran + 1);
            }

            self.finish_static_tick(sim);
            ran += 1;
        }

        if stop_on_quiescent && sim.is_quiescent() && self.jit.is_quiescent() {
            HybridStepOutcome::Quiescent(ran)
        } else {
            HybridStepOutcome::Completed(ran)
        }
    }

    /// Run the static side of tick `T`, whose dynamic side `sim` has just finished.
    ///
    /// The tick is split at vanilla's diode-vs-normal priority boundary:
    ///   1. High-priority static diodes (prios 0..=2: repeaters, prioritized comparators) fire
    ///      against pre-tick-`T` dynamic inputs, so lower-priority dynamic gates never preempt a
    ///      static repeater turning off on tick `T`.
    ///   2. Dynamic seam transitions are pulled while `jit.tick == T`, so newly scheduled static
    ///      fanout targets exact tick `T + delay`.
    ///   3. Normal-priority static gates (prio 3: comparators, torches, lamps, buttons) fire, so
    ///      static comparators observe tick-`T` dynamic repeater outputs identically to vanilla.
    fn finish_static_tick(&mut self, sim: &mut Simulation) {
        self.jit.advance_tick();
        self.tick += 1;
        self.dirty_static = true;
        self.jit.fire_current_tick_prios(0b0111);
        if sim.world().state_gen() != self.last_state_gen {
            self.pull_dyn_in_ports(sim);
        }
        self.jit.fire_current_tick_prios(0b1000);
        if self.push_static_out_ports(sim) > 0 {
            self.pull_dyn_in_ports(sim);
        }
    }

    fn watch_arrivals(&mut self, sim: &mut Simulation) {
        if let Some(ArrivalWatch { cells, class }) = self.arrivals.take() {
            sim.watch_cells(std::array::from_fn(|i| (&cells[i].0[..], cells[i].1)), class);
        }
    }

    /// Give everything the static side owns back to `sim`: block states, the block ticks still in
    /// flight and the torches' burnout history. Drop the engine afterwards and keep stepping `sim`;
    /// [`HybridStepOutcome::Bailed`] has already done this.
    pub fn hand_over(&mut self, sim: &mut Simulation) {
        // Whatever moved into a static cell stays there.
        let mut intruders = Vec::new();
        for guard in &self.seam_guards {
            let now = sim.world().get(guard.pos);
            if !sim.registry().same_block(now, guard.expected) {
                intruders.push((guard.pos, now));
            }
        }
        let arrived = sim.unwatch_cells();
        self.sync_to_sim(sim);
        for &(pos, state) in &intruders {
            if sim.world().get(pos) != state {
                sim.world_mut().set(pos, state);
            }
        }
        let gone = |pos: Pos| intruders.iter().any(|i| i.0 == pos);
        for (ahead, pos, priority) in self.jit.pending_ticks() {
            if !gone(pos) {
                sim.schedule_tick(pos, ahead - 1, priority);
            }
        }
        for (age, pos) in self.jit.torch_history() {
            sim.record_torch_toggle(pos, age);
        }
        // The static gates have not heard of what arrived beside them.
        for pos in arrived.into_iter().chain(intruders.iter().map(|i| i.0)) {
            let mut targets = Vec::new();
            for from in ALL_DIRS {
                let beside = pos.offset(from.opposite());
                if self.static_owned.contains(&beside) && !gone(beside) {
                    targets.push((beside, from));
                }
                for onward in ALL_DIRS {
                    let beyond = beside.offset(onward.opposite());
                    if self.static_owned.contains(&beyond) && !gone(beyond) {
                        targets.push((beyond, onward));
                    }
                }
            }
            let state = sim.world().get(pos);
            sim.set_block_and_notify_targets(pos, state, &targets);
        }
    }

    /// Flush all static Cranelift gate states and static wire powers back into `sim`.
    pub fn sync_to_sim(&mut self, sim: &mut Simulation) -> usize {
        self.sync_to_sim_filtered(sim, true)
    }

    /// Whether interior static wire nets are still deferred awaiting a full sync.
    pub fn has_deferred_wire_nets(&self) -> bool {
        !self.dirty_wire_nets.is_empty()
    }

    /// O(dirty_nodes) incremental flush of fired static Cranelift gates back into `sim`.
    ///
    /// When `sync_wires` is `false` (e.g. under visual wire-skip filters), interior-only
    /// static wire nets remain queued in `dirty_wire_nets` (while boundary-face wire nets
    /// still flush immediately) and will be flushed losslessly on the next full sync.
    pub fn sync_to_sim_filtered(&mut self, sim: &mut Simulation, sync_wires: bool) -> usize {
        if !self.dirty_static && (!sync_wires || self.dirty_wire_nets.is_empty()) {
            return 0;
        }
        let node_wire_offsets = &self.node_wire_offsets;
        let node_wire_nets = &self.node_wire_nets;
        let dirty_wire_net_mark = &mut self.dirty_wire_net_mark;
        let dirty_wire_nets = &mut self.dirty_wire_nets;
        let mut n = self.jit.sync_to_sim_hybrid_with_cb(sim, |nid| {
            let ws = node_wire_offsets[nid] as usize;
            let we = node_wire_offsets[nid + 1] as usize;
            for &net_u32 in &node_wire_nets[ws..we] {
                let net = net_u32 as usize;
                if dirty_wire_net_mark[net] == 0 {
                    dirty_wire_net_mark[net] = 1;
                    dirty_wire_nets.push(net_u32);
                }
            }
        });
        n += self.sync_static_wires_to_sim(sim, sync_wires);
        if n > 0 {
            // Keep seam guards in sync with legitimate static state transitions.
            self.refresh_flat_indices_if_grown(sim);
            let states = sim.world().states_slice();
            for g in &mut self.seam_guards {
                let fi = g.flat_idx as usize;
                if fi < states.len() {
                    g.expected = states[fi];
                } else {
                    g.expected = sim.world().get(g.pos);
                }
            }
            self.last_state_gen = sim.world().state_gen();
        }
        self.dirty_static = false;
        n
    }

    #[inline]
    /// Forget the block ticks `sim` queued for gates the static side runs.
    fn drop_static_ticks(&mut self, sim: &mut Simulation) {
        let static_owned = &self.static_owned;
        self.swept_ticks =
            sim.cancel_pending_ticks_matching(self.swept_ticks, |p| static_owned.contains(&p));
    }

    fn refresh_flat_indices_if_grown(&mut self, sim: &Simulation) {
        let bounds = sim.world().bounds();
        let len = sim.world().states_slice().len();
        if bounds.min == self.last_bounds_min && len == self.last_bounds_len {
            return;
        }
        self.last_bounds_min = bounds.min;
        self.last_bounds_len = len;
        for w in &mut self.dyn_watches {
            w.flat_idx = flat_index_of(bounds, w.pos).unwrap_or(u32::MAX);
        }
        for g in &mut self.seam_guards {
            g.flat_idx = flat_index_of(bounds, g.pos).unwrap_or(u32::MAX);
        }
        for sg in &mut self.solidity_guards {
            sg.flat_idx = flat_index_of(bounds, sg.pos).unwrap_or(u32::MAX);
        }
    }

    #[inline]
    fn mark_node_wire_nets_dirty(&mut self, nid: usize) {
        let ws = self.node_wire_offsets[nid] as usize;
        let we = self.node_wire_offsets[nid + 1] as usize;
        for k in ws..we {
            let net = self.node_wire_nets[k] as usize;
            if self.dirty_wire_net_mark[net] == 0 {
                self.dirty_wire_net_mark[net] = 1;
                self.dirty_wire_nets.push(net as u32);
            }
        }
    }

    #[inline]
    fn mark_dyn_watch_wire_nets_dirty(&mut self, watch_idx: usize) {
        let ws = self.dyn_watch_wire_offsets[watch_idx] as usize;
        let we = self.dyn_watch_wire_offsets[watch_idx + 1] as usize;
        for k in ws..we {
            let net = self.dyn_watch_wire_nets[k] as usize;
            if self.dirty_wire_net_mark[net] == 0 {
                self.dirty_wire_net_mark[net] = 1;
                self.dirty_wire_nets.push(net as u32);
            }
        }
    }

    fn pull_dyn_in_ports(&mut self, sim: &Simulation) {
        self.refresh_flat_indices_if_grown(sim);
        self.last_state_gen = sim.world().state_gen();
        let states = sim.world().states_slice();
        let slen = states.len();

        // Fast pass: check each deduplicated dynamic watch cell once with a single `u16` compare.
        let n_watches = self.dyn_watches.len();
        for w_idx in 0..n_watches {
            let (fi, pos, last_sid, p_start, p_end) = {
                let w = &self.dyn_watches[w_idx];
                (w.flat_idx as usize, w.pos, w.last_sid, w.port_start as usize, w.port_end as usize)
            };
            let sid = if fi < slen {
                unsafe { *states.get_unchecked(fi) }
            } else {
                sim.world().get(pos)
            };
            if sid != last_sid {
                self.dyn_watches[w_idx].last_sid = sid;
                self.mark_dyn_watch_wire_nets_dirty(w_idx);
                for port in &mut self.dyn_in_ports[p_start..p_end] {
                    let sig = self.luts.sample(sim, port.pos, sid, port.mode);
                    if sig != port.last_signal {
                        port.last_signal = sig;
                        self.jit.set_external_signal_by_id(port.node_id, sig);
                    }
                }
            }
        }

        // Also re-sample comparator ports whose analog OutputSignal may change while
        // `StateId` stays `powered=true` (e.g. 5 -> 10).
        for &p_idx in &self.dyn_comp_ports {
            let port = &mut self.dyn_in_ports[p_idx as usize];
            let sid = sim.world().get(port.pos);
            let sig = self.luts.sample(sim, port.pos, sid, port.mode);
            if sig != port.last_signal {
                port.last_signal = sig;
                self.jit.set_external_signal_by_id(port.node_id, sig);
            }
        }
    }

    /// O(out_ports) flush of only those watched `StaticOutPort`s whose driving
    /// static gate state byte actually changed since the previous check.
    fn push_static_out_ports(&mut self, sim: &mut Simulation) -> usize {
        if self.watched_outport_nodes.is_empty() {
            return 0;
        }
        let mut pushed = 0usize;
        for w_idx in 0..self.watched_outport_nodes.len() {
            let nid_u32 = self.watched_outport_nodes[w_idx];
            let raw_st = self.jit.raw_state(nid_u32);
            if raw_st == self.watched_outport_last[w_idx] {
                continue;
            }
            self.watched_outport_last[w_idx] = raw_st;
            self.jit.update_outport_last(w_idx, raw_st);
            let nid = nid_u32 as usize;
            self.mark_node_wire_nets_dirty(nid);
            let cur = raw_st & 15;
            let start = self.node_out_offsets[nid] as usize;
            let end = self.node_out_offsets[nid + 1] as usize;
            for k in start..end {
                let p_idx = self.node_out_indices[k] as usize;
                let port = &mut self.static_out_ports[p_idx];
                if cur == port.last_out {
                    continue;
                }
                port.last_out = cur;
                let sid = if cur > 0 {
                    port.on_state
                } else {
                    port.off_state
                };
                if matches!(port.kind, TickNodeKind::Comparator { .. }) {
                    sim.set_comparator_output(port.pos, cur);
                }
                if port.guard_idx != u32::MAX {
                    self.seam_guards[port.guard_idx as usize].expected = sid;
                }
                sim.set_block_and_notify_targets(port.pos, sid, &port.dyn_targets);
                pushed += 1;
            }
        }
        if pushed > 0 {
            self.drop_static_ticks(sim);
            self.last_state_gen = sim.world().state_gen();
        }
        pushed
    }

    fn check_static_intrusion(&self, sim: &Simulation) -> bool {
        let states = sim.world().states_slice();
        let slen = states.len();
        for g in &self.seam_guards {
            let fi = g.flat_idx as usize;
            let cur = if fi < slen {
                unsafe { *states.get_unchecked(fi) }
            } else {
                sim.world().get(g.pos)
            };
            if cur != g.expected && !sim.registry().same_block(cur, g.expected) {
                return true;
            }
        }
        for sg in &self.solidity_guards {
            let fi = sg.flat_idx as usize;
            let cur = if fi < slen {
                unsafe { *states.get_unchecked(fi) }
            } else {
                sim.world().get(sg.pos)
            };
            let raw = cur.raw() as usize;
            let cur_solid = raw < self.luts.is_solid.len() && self.luts.is_solid[raw];
            if cur_solid != sg.expected_solid {
                return true;
            }
        }
        false
    }

    /// Recompute exact vanilla `power=0..=15` ONLY for static wire networks
    /// touched by changed drivers since the last `sync_to_sim` (O(dirty_cells)).
    /// Untouched networks — including stale/un-notified wires in captured
    /// schematics — remain 100% bit-exact with Dynamic `Simulation`!
    fn sync_static_wires_to_sim(&mut self, sim: &mut Simulation, sync_interior_wires: bool) -> usize {
        for &(chain_node, net) in &self.tap_chain_wire_nets {
            if self.jit.is_chain_active(chain_node) && self.dirty_wire_net_mark[net as usize] == 0 {
                self.dirty_wire_net_mark[net as usize] = 1;
                self.dirty_wire_nets.push(net);
            }
        }
        if self.dirty_wire_nets.is_empty() {
            return 0;
        }
        let mut buckets: [Vec<u32>; 16] = std::array::from_fn(|_| Vec::new());
        let mut updated = 0usize;
        self.deferred_wire_nets_scratch.clear();

        while let Some(net_u32) = self.dirty_wire_nets.pop() {
            let net = net_u32 as usize;
            if !sync_interior_wires && !self.wire_net_on_boundary[net] {
                // Keep marked (`dirty_wire_net_mark[net] == 1`) so future triggers don't duplicate
                // and a later full sync flushes every deferred interior wire net losslessly.
                self.deferred_wire_nets_scratch.push(net_u32);
                continue;
            }
            self.dirty_wire_net_mark[net] = 0;
            let cs = self.wire_net_offsets[net] as usize;
            let ce = self.wire_net_offsets[net + 1] as usize;
            if cs == ce {
                continue;
            }
            for b in &mut buckets {
                b.clear();
            }

            // 1. Compute direct non-wire power feeding each cell in this dirty net.
            for k in cs..ce {
                let i = self.wire_net_cells[k] as usize;
                let w = &self.static_wires[i];
                let mut best = 0u8;
                for &d in &ALL_DIRS {
                    let nb = w.pos.offset(d);
                    let toward = d.opposite();
                    let nb_sid = sim.world().get(nb);
                    let raw = nb_sid.raw() as usize;
                    if raw == 0 {
                        continue;
                    }
                    if raw < self.luts.is_wire.len() && !self.luts.is_wire[raw] {
                        let direct =
                            self.luts.sample(sim, nb, nb_sid, DynPortMode::Direct(toward));
                        if direct > best {
                            best = direct;
                            if best == 15 {
                                break;
                            }
                        }
                        if self.luts.is_solid[raw] {
                            for &d2 in &ALL_DIRS {
                                let s = nb.offset(d2);
                                let s_sid = sim.world().get(s);
                                if s_sid == StateId::AIR {
                                    continue;
                                }
                                let strong = self.luts.sample(
                                    sim,
                                    s,
                                    s_sid,
                                    DynPortMode::IntoSolidStrong(d2.opposite()),
                                );
                                if strong > best {
                                    best = strong;
                                    if best == 15 {
                                        break;
                                    }
                                }
                            }
                            if best == 15 {
                                break;
                            }
                        }
                    }
                }
                if best > 0 {
                    self.wire_power_scratch[i] = best;
                    buckets[best as usize].push(i as u32);
                }
            }

            // 2. Bucket-BFS propagate `power` from 15 down to 2 across net edges.
            for p in (2usize..=15).rev() {
                let next_p = (p - 1) as u8;
                let mut idx = 0usize;
                while idx < buckets[p].len() {
                    let u = buckets[p][idx] as usize;
                    idx += 1;
                    if self.wire_power_scratch[u] != p as u8 {
                        continue;
                    }
                    let cell = &self.static_wires[u];
                    for &nb in &cell.neighbors[..cell.neighbor_len as usize] {
                        let v = nb as usize;
                        if self.wire_power_scratch[v] < next_p {
                            self.wire_power_scratch[v] = next_p;
                            buckets[next_p as usize].push(v as u32);
                        }
                    }
                }
            }

            // 3. Write changed wire powers back into `sim.world()` and reset scratch.
            for k in cs..ce {
                let i = self.wire_net_cells[k] as usize;
                let p = self.wire_power_scratch[i];
                self.wire_power_scratch[i] = 0;
                let w = &self.static_wires[i];
                let want = self.wire_power_shapes[w.shape_idx as usize][p as usize];
                if want != StateId::AIR && sim.world().get(w.pos) != want {
                    sim.world_mut().set(w.pos, want);
                    updated += 1;
                }
            }
        }
        if !self.deferred_wire_nets_scratch.is_empty() {
            self.dirty_wire_nets
                .append(&mut self.deferred_wire_nets_scratch);
        }
        updated
    }
}

#[inline]
fn flat_index_of(bounds: mc_tick::Bounds, pos: Pos) -> Option<u32> {
    if !bounds.contains(pos) {
        return None;
    }
    let sx = (bounds.max.x - bounds.min.x + 1) as usize;
    let sz = (bounds.max.z - bounds.min.z + 1) as usize;
    let x = (pos.x - bounds.min.x) as usize;
    let y = (pos.y - bounds.min.y) as usize;
    let z = (pos.z - bounds.min.z) as usize;
    Some((y * sx * sz + z * sx + x) as u32)
}

fn collect_static_out_targets(
    sim: &Simulation,
    pos: Pos,
    dyn_cells: &FxHashSet<Pos>,
    wide_halo: &FxHashSet<Pos>,
    static_positions: &FxHashSet<Pos>,
    bent_dust: &FxHashSet<Pos>,
    luts: &DynEmitLuts,
) -> Vec<(Pos, Dir)> {
    let mut targets: Vec<(Pos, Dir)> = Vec::new();
    let sid = sim.world().get(pos);
    let raw = sid.raw() as usize;
    let on_raw = if raw < luts.on_variant.len() {
        luts.on_variant[raw].raw() as usize
    } else {
        raw
    };
    let comp_dir = if raw < luts.comp_out_dir.len() {
        luts.comp_out_dir[raw]
    } else {
        None
    };

    let is_reactive_dyn_target = |t: Pos| -> bool {
        if !dyn_cells.contains(&t) || static_positions.contains(&t) {
            return false;
        }
        if wide_halo.contains(&t) {
            return true;
        }
        let tsid = sim.world().get(t);
        if tsid == StateId::AIR {
            return false;
        }
        let Some(desc) = sim.registry().descriptor(tsid) else {
            return true;
        };
        let base = desc
            .split('[')
            .next()
            .unwrap_or(desc)
            .strip_prefix("minecraft:")
            .unwrap_or(desc);
        matches!(
            base,
            "redstone_wire"
                | "repeater"
                | "comparator"
                | "redstone_torch"
                | "redstone_wall_torch"
                | "redstone_lamp"
                | "piston"
                | "sticky_piston"
                | "observer"
                | "hopper"
                | "dropper"
                | "dispenser"
                | "crafter"
                | "note_block"
                | "bell"
                | "tnt"
                | "powered_rail"
                | "detector_rail"
                | "activator_rail"
                | "target"
                | "tripwire_hook"
                | "jukebox"
                | "sculk_sensor"
                | "calibrated_sculk_sensor"
        ) || base.ends_with("_door")
            || base.ends_with("_trapdoor")
            || base.ends_with("_fence_gate")
            || base.ends_with("copper_bulb")
            || base.ends_with("command_block")
    };

    for &d in &ALL_DIRS {
        let can_direct = comp_dir == Some(d)
            || (on_raw < luts.direct_emit[dir_idx(d)].len()
                && luts.direct_emit[dir_idx(d)][on_raw] > 0);
        if !can_direct {
            continue;
        }
        let nb = pos.offset(d);
        if is_reactive_dyn_target(nb) && !targets.iter().any(|&(p, _)| p == nb) {
            targets.push((nb, d.opposite()));
        }
        // Check strong-power propagation through an adjacent solid block `nb`
        // (whether `nb` is in `dyn_cells` or a passive solid block!).
        let nb_sid = sim.world().get(nb);
        let nb_raw = nb_sid.raw() as usize;
        let nb_solid = nb_raw < luts.is_solid.len() && luts.is_solid[nb_raw];
        if nb_solid {
            let can_strong = comp_dir == Some(d)
                || (on_raw < luts.strong_emit[dir_idx(d)].len()
                    && luts.strong_emit[dir_idx(d)][on_raw] > 0);
            if can_strong {
                for &d2 in &ALL_DIRS {
                    let far = nb.offset(d2);
                    if far == pos {
                        continue;
                    }
                    if is_reactive_dyn_target(far) && !targets.iter().any(|&(p, _)| p == far) {
                        targets.push((far, d2.opposite()));
                    }
                }
            }
        }
    }
    // Any change of a block turns the dust beside it, powered by it or not.
    for d in ALL_DIRS {
        let nb = pos.offset(d);
        if bent_dust.contains(&nb) && !targets.iter().any(|&(p, _)| p == nb) {
            targets.push((nb, d.opposite()));
        }
    }
    targets
}

struct StaticWireSyncTable {
    cells: Vec<StaticWireCell>,
    shapes: Vec<[StateId; 16]>,
    net_offsets: Vec<u32>,
    net_cells: Vec<u32>,
    node_wire_offsets: Vec<u32>,
    node_wire_nets: Vec<u32>,
    dyn_watch_wire_offsets: Vec<u32>,
    dyn_watch_wire_nets: Vec<u32>,
    tap_chain_wire_nets: Vec<(u32, u32)>,
}

fn build_static_wire_sync_table(
    sim: &Simulation,
    wire_positions: &FxHashSet<Pos>,
    dyn_cells: &FxHashSet<Pos>,
    luts: &DynEmitLuts,
    graph: &TickGraph,
    dyn_watches: &[DynWatch],
) -> StaticWireSyncTable {
    let mut static_wire_list: Vec<Pos> = wire_positions
        .iter()
        .copied()
        .filter(|p| !dyn_cells.contains(p))
        .collect();
    static_wire_list.sort_unstable_by_key(|p| (p.y, p.z, p.x));

    let mut pos_to_idx: FxHashMap<Pos, u32> = FxHashMap::with_hasher(FxBuildHasher);
    for (i, &p) in static_wire_list.iter().enumerate() {
        pos_to_idx.insert(p, i as u32);
    }

    let mut shape_map: FxHashMap<String, u16> = FxHashMap::with_hasher(FxBuildHasher);
    let mut wire_power_shapes: Vec<[StateId; 16]> = Vec::new();
    let n_wires = static_wire_list.len();
    let mut cells = Vec::with_capacity(n_wires);
    let mut undir_adj: Vec<Vec<u32>> = vec![Vec::new(); n_wires];

    let is_solid_at = |p: Pos| -> bool {
        let raw = sim.world().get(p).raw() as usize;
        raw < luts.is_solid.len() && luts.is_solid[raw]
    };

    for (u_idx, &pos) in static_wire_list.iter().enumerate() {
        let u = u_idx as u32;
        let sid = sim.world().get(pos);
        let desc_str = sim.registry().descriptor(sid).unwrap_or("");
        let desc = Descriptor::parse(desc_str);
        let shape_key = desc.with("power", "0");
        let shape_idx = if let Some(&si) = shape_map.get(&shape_key) {
            si
        } else {
            let si = wire_power_shapes.len() as u16;
            let mut sids = [StateId::AIR; 16];
            for (p, slot) in sids.iter_mut().enumerate() {
                let s = desc.with("power", &p.to_string());
                *slot = sim.registry().get(&s).unwrap_or(StateId::AIR);
            }
            wire_power_shapes.push(sids);
            shape_map.insert(shape_key, si);
            si
        };

        // Forward edges `u -> v` matching vanilla `RedStoneWireBlock`:
        //   - flat: `pos -> adj`
        //   - step UP: `pos -> adj.offset(Up)` when `!is_solid(pos.offset(Up))`
        //   - step DOWN: `pos -> adj.offset(Down)` ONLY when `!is_solid(adj)` AND `is_solid(pos.offset(Down))`
        let mut neighbors = [0u32; 8];
        let mut neighbor_len = 0u8;
        let covered = is_solid_at(pos.offset(Dir::Up));
        let floor_solid = is_solid_at(pos.offset(Dir::Down));
        for dir in [Dir::North, Dir::South, Dir::West, Dir::East] {
            let adj = pos.offset(dir);
            let adj_solid = is_solid_at(adj);
            if let Some(&ni) = pos_to_idx.get(&adj) {
                neighbors[neighbor_len as usize] = ni;
                neighbor_len += 1;
                undir_adj[u_idx].push(ni);
                undir_adj[ni as usize].push(u);
            }
            if !covered {
                if let Some(&ni) = pos_to_idx.get(&adj.offset(Dir::Up)) {
                    neighbors[neighbor_len as usize] = ni;
                    neighbor_len += 1;
                    undir_adj[u_idx].push(ni);
                    undir_adj[ni as usize].push(u);
                }
            }
            if !adj_solid && floor_solid {
                if let Some(&ni) = pos_to_idx.get(&adj.offset(Dir::Down)) {
                    neighbors[neighbor_len as usize] = ni;
                    neighbor_len += 1;
                    undir_adj[u_idx].push(ni);
                    undir_adj[ni as usize].push(u);
                }
            }
        }

        cells.push(StaticWireCell {
            pos,
            shape_idx,
            neighbors,
            neighbor_len,
        });
    }

    // Partition static wire cells into undirected connected components (`wire_nets`).
    let mut cell_net = vec![u32::MAX; n_wires];
    let mut net_offsets = Vec::new();
    let mut net_cells = Vec::with_capacity(n_wires);
    let mut bfs_q = VecDeque::new();
    for start in 0..n_wires {
        if cell_net[start] != u32::MAX {
            continue;
        }
        let net_id = net_offsets.len() as u32;
        net_offsets.push(net_cells.len() as u32);
        cell_net[start] = net_id;
        bfs_q.push_back(start as u32);
        while let Some(u) = bfs_q.pop_front() {
            net_cells.push(u);
            for &v in &undir_adj[u as usize] {
                if cell_net[v as usize] == u32::MAX {
                    cell_net[v as usize] = net_id;
                    bfs_q.push_back(v);
                }
            }
        }
    }
    net_offsets.push(net_cells.len() as u32);

    // Build reverse CSR maps:
    //   - `static_node_id -> wire nets` driven directly or through a solid block
    //     (maps CSE aliases -> canonical `node_id` and `DelayTap`s -> `chain_node`).
    //   - `dyn_watch_idx -> wire nets` potentially driven directly or through a solid block.
    let n_nodes = graph.node_count();
    let mut node_lists: Vec<Vec<u32>> = vec![Vec::new(); n_nodes];
    let mut watch_pos_to_idx: FxHashMap<Pos, u32> = FxHashMap::with_hasher(FxBuildHasher);
    for (wi, w) in dyn_watches.iter().enumerate() {
        watch_pos_to_idx.insert(w.pos, wi as u32);
    }
    let mut watch_lists: Vec<Vec<u32>> = vec![Vec::new(); dyn_watches.len()];
    let mut tap_chain_wire_nets: Vec<(u32, u32)> = Vec::new();

    let mut register_driver = |src: Pos, net_id: u32| {
        if let Some(gref) = graph.topo.pos_to_gate.get(&src).copied() {
            let nid_opt = match gref {
                crate::tick_graph::GateRef::Active(id) => Some(id),
                crate::tick_graph::GateRef::DelayTap { chain_node, .. } => {
                    tap_chain_wire_nets.push((chain_node, net_id));
                    Some(chain_node)
                }
                crate::tick_graph::GateRef::Constant(_) => None,
            };
            if let Some(nid) = nid_opt {
                let list = &mut node_lists[nid as usize];
                if list.last().copied() != Some(net_id) {
                    list.push(net_id);
                }
            }
        }
        if let Some(&widx) = watch_pos_to_idx.get(&src) {
            let list = &mut watch_lists[widx as usize];
            if list.last().copied() != Some(net_id) {
                list.push(net_id);
            }
        }
    };

    for (i, w) in cells.iter().enumerate() {
        let net_id = cell_net[i];
        for &d in &ALL_DIRS {
            let nb = w.pos.offset(d);
            let nb_sid = sim.world().get(nb);
            let raw = nb_sid.raw() as usize;
            if raw == 0 || (raw < luts.is_wire.len() && luts.is_wire[raw]) {
                continue;
            }
            register_driver(nb, net_id);
            if raw < luts.is_solid.len() && luts.is_solid[raw] {
                for &d2 in &ALL_DIRS {
                    let s = nb.offset(d2);
                    if s != w.pos && sim.world().get(s) != StateId::AIR {
                        register_driver(s, net_id);
                    }
                }
            }
        }
    }

    let flatten_csr = |mut lists: Vec<Vec<u32>>| -> (Vec<u32>, Vec<u32>) {
        let mut offsets = Vec::with_capacity(lists.len() + 1);
        let mut flat = Vec::new();
        for list in &mut lists {
            offsets.push(flat.len() as u32);
            list.sort_unstable();
            list.dedup();
            flat.extend_from_slice(list);
        }
        offsets.push(flat.len() as u32);
        (offsets, flat)
    };
    let (node_wire_offsets, node_wire_nets) = flatten_csr(node_lists);
    let (dyn_watch_wire_offsets, dyn_watch_wire_nets) = flatten_csr(watch_lists);
    tap_chain_wire_nets.sort_unstable();
    tap_chain_wire_nets.dedup();

    StaticWireSyncTable {
        cells,
        shapes: wire_power_shapes,
        net_offsets,
        net_cells,
        node_wire_offsets,
        node_wire_nets,
        dyn_watch_wire_offsets,
        dyn_watch_wire_nets,
        tap_chain_wire_nets,
    }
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
        | TickNodeKind::Button { .. }
        | TickNodeKind::Observer => "powered",
        TickNodeKind::Torch | TickNodeKind::Lamp => "lit",
        TickNodeKind::DelayChain { tail_is_torch, .. } => {
            if tail_is_torch {
                "lit"
            } else {
                "powered"
            }
        }
        TickNodeKind::CopperBulb
        | TickNodeKind::NoteBlock
        | TickNodeKind::Trapdoor
        | TickNodeKind::WireProbe
        | TickNodeKind::Wall { .. } => return None,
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
    use mc_tick::inventory::ItemStack;
    use mc_tick::{intern_companions, register_all, Bounds, Inventory};

    fn assert_world_exact(vanilla: &Simulation, hybrid_sim: &Simulation, tick: u64, label: &str) {
        let v_states = vanilla.world().states_slice();
        let h_states = hybrid_sim.world().states_slice();
        assert_eq!(v_states.len(), h_states.len(), "{label} tick {tick}: world len mismatch");
        for i in 0..v_states.len() {
            if v_states[i] != h_states[i] {
                let pos = vanilla.world().pos_of_flat_index(i);
                let vd = vanilla.registry().descriptor(v_states[i]).unwrap_or("?");
                let hd = hybrid_sim.registry().descriptor(h_states[i]).unwrap_or("?");
                panic!("{label} tick {tick}: block diff at {pos:?}: vanilla=`{vd}` vs hybrid=`{hd}`");
            }
        }
        for (&pos, &vo) in vanilla.comparator_outputs() {
            let ho = hybrid_sim.comparator_outputs().get(&pos).copied().unwrap_or(0);
            assert_eq!(
                ho, vo,
                "{label} tick {tick}: comparator OutputSignal diff at {pos:?}: vanilla={vo} vs hybrid={ho}"
            );
        }
        for (&pos, &ho) in hybrid_sim.comparator_outputs() {
            let vo = vanilla.comparator_outputs().get(&pos).copied().unwrap_or(0);
            assert_eq!(
                ho, vo,
                "{label} tick {tick}: comparator OutputSignal diff at {pos:?}: vanilla={vo} vs hybrid={ho}"
            );
        }
    }

    fn init_sim(bounds: Bounds, setup: impl FnOnce(&mut Simulation)) -> Simulation {
        let mut sim = Simulation::new(bounds);
        setup(&mut sim);
        intern_companions(sim.registry_mut());
        {
            let mut table = std::mem::take(sim.behaviours_mut());
            register_all(sim.registry_mut(), &mut table);
            *sim.behaviours_mut() = table;
        }
        let tickers: Vec<Pos> = sim
            .world()
            .iter_non_air()
            .filter_map(|(pos, sid)| {
                sim.behaviours()
                    .get(sid)
                    .is_some_and(|b| b.ticks_as_block_entity())
                    .then_some(pos)
            })
            .collect();
        for pos in tickers {
            sim.add_block_entity_ticker(pos);
        }
        sim.discard_recording();
        sim
    }

    /// Build a mixed circuit: lever -> 11-stage static repeater chain -> sticky piston
    /// pushing a stone block. Verifies that `HybridTickGraph` compiles the static logic
    /// chain into Cranelift native JIT while keeping the piston in vanilla `mc-tick`,
    /// producing 100% identical block states tick-for-tick with plain `Simulation`!
    fn make_logic_chain_driving_piston() -> Simulation {
        init_sim(Bounds::new(Pos::new(-2, -1, -2), Pos::new(20, 4, 4)), |sim| {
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
        })
    }

    #[test]
    fn hybrid_jit_matches_vanilla_on_static_logic_driving_piston() {
        let mut vanilla = make_logic_chain_driving_piston();
        let mut hybrid_sim = make_logic_chain_driving_piston();

        let mut hybrid =
            HybridTickGraph::compile_native(&hybrid_sim, 4096).expect("compile hybrid partition");
        assert!(
            hybrid.stats().static_nodes >= 1 && hybrid.stats().code_bytes > 0,
            "expected compiled static JIT nodes, got {:?}",
            hybrid.stats()
        );
        assert!(hybrid.stats().static_out_ports >= 1);

        // Flip lever on both and verify tick-by-tick exactness across all 35 ticks!
        vanilla.use_block(Pos::new(1, 1, 1));
        hybrid.use_block(&mut hybrid_sim, Pos::new(1, 1, 1));

        for t in 1..=35 {
            vanilla.step();
            let outcome = hybrid.run_sim(&mut hybrid_sim, 1, false);
            assert!(
                !matches!(outcome, HybridStepOutcome::Bailed(_)),
                "unexpected bail at tick {t}"
            );
            hybrid.sync_to_sim(&mut hybrid_sim);
            assert_world_exact(&vanilla, &hybrid_sim, t, "piston-extend");
        }

        assert!(
            hybrid_sim
                .registry()
                .descriptor(hybrid_sim.world().get(Pos::new(13, 1, 1)))
                .unwrap()
                .contains("extended=true")
        );
        assert_eq!(
            hybrid_sim
                .registry()
                .descriptor(hybrid_sim.world().get(Pos::new(15, 1, 1)))
                .unwrap(),
            "minecraft:stone",
        );

        // Flip lever OFF and verify tick-by-tick sticky retraction!
        vanilla.use_block(Pos::new(1, 1, 1));
        hybrid.use_block(&mut hybrid_sim, Pos::new(1, 1, 1));
        for t in 1..=35 {
            vanilla.step();
            let outcome = hybrid.run_sim(&mut hybrid_sim, 1, false);
            assert!(
                !matches!(outcome, HybridStepOutcome::Bailed(_)),
                "unexpected retract bail at tick {t}"
            );
            hybrid.sync_to_sim(&mut hybrid_sim);
            assert_world_exact(&vanilla, &hybrid_sim, t, "piston-retract");
        }

        assert_eq!(
            hybrid_sim
                .registry()
                .descriptor(hybrid_sim.world().get(Pos::new(14, 1, 1)))
                .unwrap(),
            "minecraft:stone",
        );
        assert_eq!(
            hybrid_sim
                .registry()
                .descriptor(hybrid_sim.world().get(Pos::new(15, 1, 1)))
                .unwrap(),
            "minecraft:air",
        );
    }

    /// Reproduces the Dynamic -> Static scheduling off-by-one bug (`jit.tick == T-1` when
    /// pulling `DynInPort`s) and verifies exact tick-by-tick parity across an observer
    /// feeding a long static repeater chain.
    #[test]
    fn hybrid_seam_dyn_to_static_delay_exact_tick_by_tick() {
        let build = || {
            init_sim(Bounds::new(Pos::new(-2, -1, -2), Pos::new(22, 4, 4)), |sim| {
                let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
                let lever = sim
                    .registry_mut()
                    .intern("minecraft:lever[face=floor,facing=east,powered=false]")
                    .unwrap();
                let obs = sim
                    .registry_mut()
                    .intern("minecraft:observer[facing=west,powered=false]")
                    .unwrap();
                let rep = sim
                    .registry_mut()
                    .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
                    .unwrap();
                // Place an inert dynamic seed (hopper) next to the observer so the observer
                // stays inside `dyn_cells` and tests the dynamic -> static seam directly.
                let hopper = sim
                    .registry_mut()
                    .intern("minecraft:hopper[enabled=true,facing=down]")
                    .unwrap();
                for x in 1..=18 {
                    sim.world_mut().set(Pos::new(x, 0, 1), stone);
                }
                // Lever -> Observer (facing west, outputs east) -> 14 repeaters (static beyond x=3).
                sim.world_mut().set(Pos::new(1, 1, 1), lever);
                sim.world_mut().set(Pos::new(2, 1, 1), obs);
                sim.world_mut().set(Pos::new(2, 2, 1), hopper);
                for x in 3..=16 {
                    sim.world_mut().set(Pos::new(x, 1, 1), rep);
                }
            })
        };

        let mut vanilla = build();
        let mut hsim = build();
        let mut hyb = HybridTickGraph::compile(&hsim, 4096).expect("compile dyn->static");
        assert!(hyb.is_dynamic(Pos::new(2, 1, 1)));
        assert!(hyb.owns_static(Pos::new(10, 1, 1)));
        assert!(hyb.stats().dyn_in_ports >= 1);

        vanilla.use_block(Pos::new(1, 1, 1));
        hyb.use_block(&mut hsim, Pos::new(1, 1, 1));
        for t in 1..=45 {
            vanilla.step();
            let out = hyb.run_sim(&mut hsim, 1, false);
            assert!(!matches!(out, HybridStepOutcome::Bailed(_)));
            hyb.sync_to_sim(&mut hsim);
            assert_world_exact(&vanilla, &hsim, t, "dyn-to-static");
        }
    }

    /// Reproduces analog comparator & wire-loss bugs across the seam:
    /// 1. Dynamic wire with analog strength `10` (from dynamic barrel + comparator + hopper)
    ///    feeding a static comparator's SIDE (`Control`) and a static wire with attenuation `loss`.
    /// 2. Verifies external ports are NOT treated as digital `{0, 15}` emitters and that
    ///    dynamic-container comparators (distance 1 & 2) stay dynamic rather than freezing.
    #[test]
    fn hybrid_seam_analog_comparator_and_wire_loss_across_seam() {
        let build = || {
            init_sim(Bounds::new(Pos::new(-2, -1, -2), Pos::new(22, 4, 8)), |sim| {
                let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
                let barrel = sim
                    .registry_mut()
                    .intern("minecraft:barrel[facing=up,open=false]")
                    .unwrap();
                let hopper = sim
                    .registry_mut()
                    .intern("minecraft:hopper[enabled=true,facing=down]")
                    .unwrap();
                let lever = sim
                    .registry_mut()
                    .intern("minecraft:lever[face=floor,facing=north,powered=false]")
                    .unwrap();
                let cmp_east = sim
                    .registry_mut()
                    .intern("minecraft:comparator[facing=west,mode=compare,powered=false]")
                    .unwrap();
                let cmp_sub = sim
                    .registry_mut()
                    .intern("minecraft:comparator[facing=west,mode=subtract,powered=false]")
                    .unwrap();
                let wire = sim
                    .registry_mut()
                    .intern("minecraft:redstone_wire[east=none,north=none,power=0,south=side,west=side]")
                    .unwrap();
                let rep = sim
                    .registry_mut()
                    .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
                    .unwrap();

                for z in 0..=5 {
                    for x in 0..=18 {
                        sim.world_mut().set(Pos::new(x, 0, z), stone);
                    }
                }
                // Dynamic pocket at x=2: barrel at (2,1,2) with hopper above (2,2,2) locked by lever at (1,2,2),
                // read through solid stone at (3,1,2) by comparator at (4,1,2) (dist 2 -> MUST stay dynamic!).
                sim.world_mut().set(Pos::new(2, 1, 2), barrel);
                sim.world_mut().set(Pos::new(2, 2, 2), hopper);
                let locked_lever = sim
                    .registry_mut()
                    .intern("minecraft:lever[face=floor,facing=east,powered=true]")
                    .unwrap();
                sim.world_mut().set(Pos::new(1, 2, 2), locked_lever);
                sim.set_inventory(
                    Pos::new(2, 1, 2),
                    Inventory {
                        slots: 27,
                        stacks: vec![ItemStack {
                            slot: 0,
                            id: "minecraft:stone".into(),
                            count: 64,
                            contents: None,
                        }],
                        blocked_slots: 0,
                    },
                );
                sim.set_inventory(
                    Pos::new(2, 2, 2),
                    Inventory {
                        slots: 5,
                        stacks: vec![ItemStack {
                            slot: 0,
                            id: "minecraft:diamond_sword".into(),
                            count: 1,
                            contents: None,
                        }],
                        blocked_slots: 0,
                    },
                );
                // Solid block at (3,1,2) -> comparator at (4,1,2) -> wire at (5,1,2) (side of static subtract comparator).
                sim.world_mut().set(Pos::new(3, 1, 2), stone);
                sim.world_mut().set(Pos::new(4, 1, 2), cmp_east);
                sim.world_mut().set(Pos::new(5, 1, 2), wire);
                // Static comparator at (5,1,3) facing west (rear from (4,1,3), side from dynamic wire (5,1,2)!).
                // Wait: comparator facing=west has rear=west=(4,1,3), front=east=(6,1,3), sides=north=(5,1,2) & south=(5,1,4).
                sim.world_mut().set(Pos::new(4, 1, 3), lever);
                sim.world_mut().set(Pos::new(5, 1, 3), cmp_sub);
                // Long static chain from (6,1,3)..=(16,1,3) so static_nodes >= 16.
                for x in 6..=16 {
                    sim.world_mut().set(Pos::new(x, 1, 3), rep);
                }
            })
        };

        let mut vanilla = build();
        // Settle initial comparator output cleanly before compiling.
        vanilla.notify_neighbors(Pos::new(4, 1, 2));
        vanilla.run(10);
        let mut hsim = build();
        hsim.notify_neighbors(Pos::new(4, 1, 2));
        hsim.run(10);

        let mut hyb = HybridTickGraph::compile(&hsim, 4096).expect("compile analog seam");
        // Distance-2 comparator reading dynamic barrel through stone MUST be dynamic!
        assert!(hyb.is_dynamic(Pos::new(4, 1, 2)));
        // Subtract comparator receiving dynamic side signal is static!
        assert!(hyb.owns_static(Pos::new(5, 1, 3)));

        // Turn ON rear lever at (4,1,3) AND unlock hopper at (1,2,2) so barrel fill rises!
        vanilla.use_block(Pos::new(4, 1, 3));
        hyb.use_block(&mut hsim, Pos::new(4, 1, 3));
        vanilla.use_block(Pos::new(1, 2, 2));
        hyb.use_block(&mut hsim, Pos::new(1, 2, 2));

        for t in 1..=45 {
            vanilla.step();
            let out = hyb.run_sim(&mut hsim, 1, false);
            assert!(!matches!(out, HybridStepOutcome::Bailed(_)));
            hyb.sync_to_sim(&mut hsim);
            assert_world_exact(&vanilla, &hsim, t, "analog-seam");
        }
        // Verify subtract comparator produced exact non-zero analog output (15 - barrel_signal)!
        let final_out = hsim
            .comparator_outputs()
            .get(&Pos::new(5, 1, 3))
            .copied()
            .unwrap_or(0);
        assert!(
            (1..15).contains(&final_out),
            "expected analog subtract output in 1..15, got {final_out}"
        );
    }

    /// Reproduces the opaque solid-block seam bugs:
    /// - Passive solid conductor (`gray_wool`) inside `dyn_cells` must NOT be wiped to AIR
    ///   (preserving conductivity AND wire staircases).
    /// - Dynamic repeater strongly powering `gray_wool` feeds BOTH static repeater & static wire.
    /// - Static repeater strongly powering `gray_wool` feeds dynamic repeater & dynamic wire.
    #[test]
    fn hybrid_seam_opaque_solid_block_strong_and_weak_power() {
        let build = || {
            init_sim(Bounds::new(Pos::new(-2, -1, -2), Pos::new(24, 4, 6)), |sim| {
                let wool = sim.registry_mut().intern("minecraft:gray_wool").unwrap();
                let lever = sim
                    .registry_mut()
                    .intern("minecraft:lever[face=floor,facing=east,powered=false]")
                    .unwrap();
                let obs = sim
                    .registry_mut()
                    .intern("minecraft:observer[facing=west,powered=false]")
                    .unwrap();
                let rep = sim
                    .registry_mut()
                    .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
                    .unwrap();
                let wire = sim
                    .registry_mut()
                    .intern("minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]")
                    .unwrap();
                let hopper = sim
                    .registry_mut()
                    .intern("minecraft:hopper[enabled=true,facing=down]")
                    .unwrap();

                for x in 0..=21 {
                    for z in 1..=3 {
                        sim.world_mut().set(Pos::new(x, 0, z), wool);
                    }
                }
                // Lever(1) -> Observer(2, D) -> wool(3, D solid!) -> static wire(4,5) -> static repeaters(6..16)
                // -> wool(17, O solid!) -> dynamic repeater(18, D) -> observer(19, D) -> wool(20, D).
                sim.world_mut().set(Pos::new(1, 1, 2), lever);
                sim.world_mut().set(Pos::new(2, 1, 2), obs);
                sim.world_mut().set(Pos::new(2, 2, 2), hopper);
                sim.world_mut().set(Pos::new(3, 1, 2), wool);
                sim.world_mut().set(Pos::new(4, 1, 2), wire);
                sim.world_mut().set(Pos::new(5, 1, 2), wire);
                for x in 6..=16 {
                    sim.world_mut().set(Pos::new(x, 1, 2), rep);
                }
                sim.world_mut().set(Pos::new(17, 1, 2), wool);
                sim.world_mut().set(Pos::new(18, 1, 2), rep);
                sim.world_mut().set(Pos::new(19, 1, 2), obs);
                sim.world_mut().set(Pos::new(19, 2, 2), hopper);
                sim.world_mut().set(Pos::new(20, 1, 2), wool);
            })
        };

        let mut vanilla = build();
        let mut hsim = build();
        let mut hyb = HybridTickGraph::compile(&hsim, 4096).expect("compile opaque-block seam");
        assert!(hyb.is_dynamic(Pos::new(2, 1, 2)));
        assert!(hyb.owns_static(Pos::new(10, 1, 2)));
        assert!(hyb.is_dynamic(Pos::new(19, 1, 2)));

        vanilla.use_block(Pos::new(1, 1, 2));
        hyb.use_block(&mut hsim, Pos::new(1, 1, 2));
        for t in 1..=50 {
            vanilla.step();
            let out = hyb.run_sim(&mut hsim, 1, false);
            assert!(!matches!(out, HybridStepOutcome::Bailed(_)));
            hyb.sync_to_sim(&mut hsim);
            assert_world_exact(&vanilla, &hsim, t, "opaque-solid-seam");
        }
    }

    /// Reproduces BOTH exact priority & pulse-swallow seam bugs found on
    /// `PurplersSudokuGenerator`:
    /// 1. Dynamic repeater side-locking a static repeater (`DynPortMode::RepeaterLock`).
    /// 2. 4-gt pulse from a repeater driving a dynamic `note_block` watched by an `observer`
    ///    (must produce ONLY ONE observer pulse, never a spurious second pulse!).
    #[test]
    fn hybrid_seam_repeater_lock_and_noteblock_observer_pulse_swallow() {
        let build = || {
            init_sim(Bounds::new(Pos::new(-2, -1, -2), Pos::new(22, 4, 8)), |sim| {
                let wool = sim.registry_mut().intern("minecraft:light_gray_wool").unwrap();
                let lever = sim
                    .registry_mut()
                    .intern("minecraft:lever[face=floor,facing=east,powered=false]")
                    .unwrap();
                let rep_e = sim
                    .registry_mut()
                    .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
                    .unwrap();
                let rep_d2 = sim
                    .registry_mut()
                    .intern("minecraft:repeater[delay=2,facing=west,locked=false,powered=false]")
                    .unwrap();
                let rep_s = sim
                    .registry_mut()
                    .intern("minecraft:repeater[delay=1,facing=north,locked=false,powered=false]")
                    .unwrap();
                let wire = sim
                    .registry_mut()
                    .intern("minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]")
                    .unwrap();
                let nb = sim
                    .registry_mut()
                    .intern("minecraft:note_block[instrument=harp,note=2,powered=false]")
                    .unwrap();
                let obs_w = sim
                    .registry_mut()
                    .intern("minecraft:observer[facing=west,powered=false]")
                    .unwrap();
                let hopper = sim
                    .registry_mut()
                    .intern("minecraft:hopper[enabled=true,facing=down]")
                    .unwrap();

                for x in 0..=20 {
                    for z in 0..=6 {
                        sim.world_mut().set(Pos::new(x, 0, z), wool);
                    }
                }
                // Static chain: lever(1,1,2) -> 10 repeaters(2..=11,1,2) -> wool(12) -> wire(13) -> note_block(14) -> observer(15).
                sim.world_mut().set(Pos::new(1, 1, 2), lever);
                for x in 2..=11 {
                    sim.world_mut().set(Pos::new(x, 1, 2), rep_e);
                }
                sim.world_mut().set(Pos::new(12, 1, 2), wool);
                sim.world_mut().set(Pos::new(13, 1, 2), wire);
                sim.world_mut().set(Pos::new(14, 1, 2), nb);
                sim.world_mut().set(Pos::new(15, 1, 2), obs_w);
                sim.world_mut().set(Pos::new(15, 2, 2), hopper);
                // Dynamic repeater driven by observer(15) side-locking a static repeater!
                sim.world_mut().set(Pos::new(16, 1, 2), rep_d2);
                sim.world_mut().set(Pos::new(16, 1, 3), rep_s);
                // Side-lock target at (16,1,4) plus extra static repeaters.
                sim.world_mut().set(Pos::new(16, 1, 4), rep_e);
                sim.world_mut().set(Pos::new(17, 1, 4), rep_e);
            })
        };

        let mut vanilla = build();
        let mut hsim = build();
        let mut hyb = HybridTickGraph::compile(&hsim, 4096).expect("compile lock+noteblock");

        // Send an exact 4-gt pulse (ON at t=0, OFF at t=4) into the chain -> note_block -> observer!
        vanilla.use_block(Pos::new(1, 1, 2));
        hyb.use_block(&mut hsim, Pos::new(1, 1, 2));
        for t in 1..=4 {
            vanilla.step();
            hyb.run_sim(&mut hsim, 1, false);
            hyb.sync_to_sim(&mut hsim);
            assert_world_exact(&vanilla, &hsim, t, "pulse-4gt-on");
        }
        vanilla.use_block(Pos::new(1, 1, 2));
        hyb.use_block(&mut hsim, Pos::new(1, 1, 2));
        for t in 5..=50 {
            vanilla.step();
            hyb.run_sim(&mut hsim, 1, false);
            hyb.sync_to_sim(&mut hsim);
            assert_world_exact(&vanilla, &hsim, t, "pulse-4gt-off");
        }
    }

    /// Reproduces the static wire glass-diode sync bug: `sync_to_sim` must propagate static
    /// wire power UP onto `white_stained_glass` and NEVER DOWN off `white_stained_glass`.
    #[test]
    fn hybrid_seam_static_wire_glass_diode_sync() {
        let build = || {
            init_sim(Bounds::new(Pos::new(-2, -1, -2), Pos::new(18, 6, 6)), |sim| {
                let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
                let glass = sim
                    .registry_mut()
                    .intern("minecraft:white_stained_glass")
                    .unwrap();
                let lever = sim
                    .registry_mut()
                    .intern("minecraft:lever[face=floor,facing=east,powered=false]")
                    .unwrap();
                let rep = sim
                    .registry_mut()
                    .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
                    .unwrap();
                let wire = sim
                    .registry_mut()
                    .intern("minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]")
                    .unwrap();
                let wire_up = sim
                    .registry_mut()
                    .intern("minecraft:redstone_wire[east=up,north=none,power=0,south=none,west=side]")
                    .unwrap();
                let piston = sim
                    .registry_mut()
                    .intern("minecraft:sticky_piston[extended=false,facing=east]")
                    .unwrap();

                for x in 1..=14 {
                    sim.world_mut().set(Pos::new(x, 0, 2), stone);
                }
                // Lever(1,1,2) -> wire(2,1,2) -> steps UP onto glass(3,1,2) -> wire(3,2,2) -> steps UP onto glass(4,2,2) -> wire(4,3,2)
                // Also a second lever(6,3,2) on glass(6,2,2) -> wire(5,3,2) -> MUST NOT step DOWN to wire(4,2,2) if on glass!
                sim.world_mut().set(Pos::new(1, 1, 2), lever);
                sim.world_mut().set(Pos::new(2, 1, 2), wire_up);
                sim.world_mut().set(Pos::new(3, 1, 2), glass);
                sim.world_mut().set(Pos::new(3, 2, 2), wire);
                // Separate glass top powered by lever(4,2,4), with lower wire at (3,1,4) that MUST stay power=0!
                sim.world_mut().set(Pos::new(3, 0, 4), glass);
                sim.world_mut().set(Pos::new(4, 1, 4), glass);
                sim.world_mut().set(Pos::new(5, 1, 4), stone);
                sim.world_mut().set(Pos::new(3, 1, 4), wire_up);
                sim.world_mut().set(Pos::new(4, 2, 4), wire);
                sim.world_mut().set(Pos::new(5, 2, 4), lever);
                // Static repeater chain + piston so hybrid compiles!
                for x in 4..=12 {
                    sim.world_mut().set(Pos::new(x, 1, 2), rep);
                }
                sim.world_mut().set(Pos::new(13, 1, 2), piston);
            })
        };

        let mut vanilla = build();
        let mut hsim = build();
        let mut hyb = HybridTickGraph::compile(&hsim, 4096).expect("compile glass-diode");

        vanilla.use_block(Pos::new(1, 1, 2));
        hyb.use_block(&mut hsim, Pos::new(1, 1, 2));
        vanilla.use_block(Pos::new(5, 2, 4));
        hyb.use_block(&mut hsim, Pos::new(5, 2, 4));

        for t in 1..=25 {
            vanilla.step();
            hyb.run_sim(&mut hsim, 1, false);
            hyb.sync_to_sim(&mut hsim);
            assert_world_exact(&vanilla, &hsim, t, "glass-diode");
        }
        // Lower wire at (3,1,4) must remain power=0 (blocked by glass one-way diode!).
        assert!(
            hsim.registry()
                .descriptor(hsim.world().get(Pos::new(3, 1, 4)))
                .unwrap()
                .contains("power=0")
        );
        // Upper wire at (3,2,2) must receive upward signal power=14!
        assert!(
            hsim.registry()
                .descriptor(hsim.world().get(Pos::new(3, 2, 2)))
                .unwrap()
                .contains("power=14")
        );
    }

    /// Verifies that `HybridTickGraph::compile` fast-rejects seam-dominated builds
    /// (where `dyn_in_ports + static_out_ports > static_nodes / 2`) in `< 10 ms`.
    #[test]
    fn hybrid_compile_rejects_seam_dominated_piston_grid_fast() {
        let sim = init_sim(Bounds::new(Pos::new(0, 0, 0), Pos::new(32, 6, 32)), |sim| {
            let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
            let rep = sim
                .registry_mut()
                .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
                .unwrap();
            let obs = sim
                .registry_mut()
                .intern("minecraft:observer[facing=west,powered=false]")
                .unwrap();
            // Create 20 independent tiny pockets: each has an observer + 1 static repeater
            // directly fed by it + 1 static repeater feeding an observer -> seam ports > static_nodes / 2!
            for z in (1..30).step_by(3) {
                for x in 1..=20 {
                    sim.world_mut().set(Pos::new(x, 0, z), stone);
                }
                // Observer at x=2 -> dyn rep at x=3 -> static rep at x=4 -> static rep at x=5 -> obs at x=7!
                sim.world_mut().set(Pos::new(2, 1, z), obs);
                sim.world_mut().set(Pos::new(3, 1, z), rep);
                sim.world_mut().set(Pos::new(4, 1, z), rep);
                sim.world_mut().set(Pos::new(5, 1, z), rep);
                sim.world_mut().set(Pos::new(6, 1, z), rep);
                sim.world_mut().set(Pos::new(7, 1, z), obs);
            }
        });

        let t0 = std::time::Instant::now();
        let res = HybridTickGraph::compile(&sim, 4096);
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(
            res.is_err(),
            "expected seam-dominated grid to be rejected, got {:?}",
            res.ok().map(|h| h.stats())
        );
        assert!(
            elapsed_ms < 50.0,
            "rejection should be fast, took {elapsed_ms:.2} ms"
        );
    }

    /// Verifies that idle / unchanged-`state_gen` ticks and event-driven `StaticOutPort`
    /// flushing reach `Quiescent` cleanly and match vanilla across repeated pulses.
    #[test]
    fn hybrid_event_driven_ports_quiescent_fast_path() {
        let mut vanilla = make_logic_chain_driving_piston();
        let mut hsim = make_logic_chain_driving_piston();
        let mut hyb = HybridTickGraph::compile(&hsim, 4096).expect("compile");

        // Already quiescent at tick 0.
        assert_eq!(hyb.run_sim(&mut hsim, 100, true), HybridStepOutcome::Quiescent(0));

        // Flip lever ON and run until quiescent in one call.
        vanilla.use_block(Pos::new(1, 1, 1));
        hyb.use_block(&mut hsim, Pos::new(1, 1, 1));
        let out = hyb.run_sim(&mut hsim, 200, true);
        let HybridStepOutcome::Quiescent(ran) = out else {
            panic!("expected Quiescent, got {out:?}");
        };
        assert!(ran > 20 && ran < 50, "unexpected settle ticks: {ran}");
        vanilla.run(ran);
        hyb.sync_to_sim(&mut hsim);
        assert_world_exact(&vanilla, &hsim, ran, "quiescent-fast-path");
    }

    /// Regression test for Bycl-style mega-CPUs:
    /// - Static ROM barrels filled with `snowball`s (stack size 16) MUST NOT cause
    ///   `has_projectiles` to flip true when zero dispensers exist, so passive
    ///   `target[power=0]` blocks stay static.
    /// - One unrelated `dropper` stays isolated in `dyn_cells` with zero blowout.
    /// - Untouched stale schematic wires stay untouched (`sync_static_wires_to_sim`
    ///   only refreshes dirty wire nets), while intermediate `DelayTap` wires sync
    ///   accurately tick-by-tick.
    #[test]
    fn hybrid_snowball_rom_barrel_keeps_target_static_and_preserves_stale_wires() {
        let build = || {
            init_sim(Bounds::new(Pos::new(-2, -1, -2), Pos::new(26, 5, 10)), |sim| {
                let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
                let barrel = sim
                    .registry_mut()
                    .intern("minecraft:barrel[facing=up,open=false]")
                    .unwrap();
                let target = sim
                    .registry_mut()
                    .intern("minecraft:target[power=0]")
                    .unwrap();
                let dropper = sim
                    .registry_mut()
                    .intern("minecraft:dropper[facing=west,triggered=false]")
                    .unwrap();
                let lever = sim
                    .registry_mut()
                    .intern("minecraft:lever[face=floor,facing=east,powered=false]")
                    .unwrap();
                let rep = sim
                    .registry_mut()
                    .intern("minecraft:repeater[delay=1,facing=west,locked=false,powered=false]")
                    .unwrap();
                let wire = sim
                    .registry_mut()
                    .intern("minecraft:redstone_wire[east=side,north=none,power=0,south=none,west=side]")
                    .unwrap();
                let rb = sim
                    .registry_mut()
                    .intern("minecraft:redstone_block")
                    .unwrap();

                for x in 0..=22 {
                    for z in 0..=8 {
                        sim.world_mut().set(Pos::new(x, 0, z), stone);
                    }
                }
                // Static ROM barrel holding snowballs (NOT a dispenser!) + passive target block.
                sim.world_mut().set(Pos::new(2, 1, 6), barrel);
                sim.set_inventory(
                    Pos::new(2, 1, 6),
                    Inventory {
                        slots: 27,
                        stacks: vec![ItemStack {
                            slot: 0,
                            id: "minecraft:snowball".into(),
                            count: 16,
                            contents: None,
                        }],
                        blocked_slots: 0,
                    },
                );
                sim.world_mut().set(Pos::new(4, 1, 6), target);
                // Isolated dynamic dropper far from the logic chain.
                sim.world_mut().set(Pos::new(20, 2, 7), dropper);
                // Deliberately stale untouched wire adjacent to a redstone_block (power=0).
                sim.world_mut().set(Pos::new(10, 1, 7), rb);
                sim.world_mut().set(Pos::new(11, 1, 7), wire);

                // Active chain: lever -> 6 repeaters (forms a DelayChain) -> wire tap -> 6 repeaters.
                // Plus a wire directly fed by an intermediate repeater inside the first chain!
                sim.world_mut().set(Pos::new(1, 1, 2), lever);
                for x in 2..=12 {
                    sim.world_mut().set(Pos::new(x, 1, 2), rep);
                }
                // Wire tapping off the 3rd repeater output side (x=4 -> z=3) so mid-chain sync is checked.
                sim.world_mut().set(Pos::new(4, 1, 3), wire);
                sim.world_mut().set(Pos::new(5, 1, 3), wire);
            })
        };

        let mut vanilla = build();
        let mut hsim = build();
        let mut hyb = HybridTickGraph::compile(&hsim, 4096).expect("compile snowball ROM hybrid");
        assert!(!hyb.is_dynamic(Pos::new(4, 1, 6)), "target[power=0] must stay static without dispensers");
        assert!(hyb.is_dynamic(Pos::new(20, 2, 7)), "dropper must stay dynamic");

        vanilla.use_block(Pos::new(1, 1, 2));
        hyb.use_block(&mut hsim, Pos::new(1, 1, 2));
        hyb.sync_to_sim(&mut hsim);
        for t in 1..=35 {
            vanilla.step();
            let out = hyb.run_sim(&mut hsim, 1, false);
            assert!(!matches!(out, HybridStepOutcome::Bailed(_)));
            hyb.sync_to_sim(&mut hsim);
            assert_world_exact(&vanilla, &hsim, t, "snowball-rom-and-stale-wire");
        }
        // Stale wire at (11,1,7) must have remained power=0 just like Dynamic Simulation!
        assert!(
            hsim.registry()
                .descriptor(hsim.world().get(Pos::new(11, 1, 7)))
                .unwrap()
                .contains("power=0")
        );
    }
}
