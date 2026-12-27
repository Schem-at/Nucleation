//! The simulation driver: the phase walk and the control surface.
//!
//! This is the crate's public face. It owns the world and the queues, walks the
//! ten phases in order, and offers the controls the product needs: step, run,
//! reset, checkpoint, restore.
//!
//! No block behaviour lives here. Behaviour arrives in a later phase of the
//! project via a registry; this module's job is to be the thing whose ordering
//! is already right when that happens.

#[path = "../eggs.rs"]
mod eggs;
#[path = "../falling.rs"]
pub(crate) mod falling;
#[path = "../loaded_tickers.rs"]
mod loaded_tickers;
#[cfg(feature = "live-wire-plans")]
#[path = "../transitions.rs"]
mod transitions;
#[cfg(feature = "live-wire-plans")]
pub use transitions::{TransitionAction, TransitionCache, TransitionRunner, TransitionStats};

mod checkpoint;
mod entities;
pub use entities::{ExitedArrow, ExitedItem, ExitedMinecart};
mod phases;
#[cfg(test)]
mod tests;
use crate::behaviour::{BehaviourTable, BlockChange, PendingMove};
use crate::phase::Phase;

/// Whether a state descriptor names a comparator.
fn is_comparator(descriptor: &str) -> bool {
    crate::state::block_name(descriptor) == "minecraft:comparator"
}

use crate::pos::{Bounds, Dir, Pos};
use crate::schedule::{BlockEvent, EventQueue, TickPriority, TickQueue};
use crate::state::{StateId, StateRegistry};
use crate::world::World;

/// How many times the block-events phase may chain within one tick before the
/// simulation gives up.
///
/// Events legitimately enqueue further events, so the phase loops until a drain
/// comes back empty. A contraption bug — or a bug of ours — could make that
/// never happen, and hanging is a worse failure than reporting. The number is
/// generous enough that no real build should reach it.
const MAX_EVENT_CHAIN: usize = 1024;

#[derive(Default)]
struct MovingPhaseScratch {
    due: Vec<PendingMove>,
    due_ticks: Vec<crate::schedule::ScheduledTick>,
    events_batch: Vec<BlockEvent>,
    events_refused: Vec<BlockEvent>,
    cart_obstacles: Vec<crate::piston::ShapeBox>,
    #[allow(clippy::type_complexity)]
    before_carts: Vec<([u64; 3], [u64; 3], bool, bool, bool, bool, bool)>,
}

impl std::fmt::Debug for MovingPhaseScratch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Reusable allocation capacity is not simulation state.
        f.write_str("MovingPhaseScratch")
    }
}

/// One recorded entity observation.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityEvent {
    /// The entity moved (or first appeared).
    Moved {
        /// Trace-stable id.
        id: u32,
        /// e.g. `minecraft:item`.
        entity_type: String,
        /// Position after the tick.
        pos: [f64; 3],
        /// Velocity after the tick.
        velocity: [f64; 3],
    },
    /// The entity left the world.
    Removed {
        /// Trace-stable id.
        id: u32,
    },
}

/// Per-phase copy of a moving body's obstacle, in body iteration order.
/// A passenger only needs its box recomputed when its own cart moves.
struct CartObstacle {
    body: usize,
    vehicle: Option<u32>,
    bounds: Option<crate::piston::ShapeBox>,
}

/// The simulation's world as item physics sees it.
struct SimCollision<'a> {
    world: &'a World,
    solidity: &'a [bool],
    frictions: &'a [f32],
    heights: &'a [f32],
    shapes: &'a [crate::collision::Shape],
    physics_origin: [f64; 3],
    webs: &'a [bool],
    water_kinds: &'a [Option<crate::fluid::WaterKind>],
    lava_kinds: &'a [Option<crate::fluid::WaterKind>],
    bubble_kinds: &'a [Option<bool>],
    rails: &'a [Option<crate::minecart::Rail>],
    conductors: &'a [bool],
    data_version: Option<i32>,
}

impl crate::entity::CollisionWorld for SimCollision<'_> {
    fn solid_bounds(&self) -> Option<crate::pos::Bounds> {
        Some(self.world.bounds())
    }
    fn is_solid(&self, pos: Pos) -> bool {
        let state = self.world.get(pos);
        self.solidity
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(false)
    }
    fn friction(&self, pos: Pos) -> f32 {
        let state = self.world.get(pos);
        self.frictions
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(0.6)
    }
    fn water(&self, pos: Pos) -> Option<crate::fluid::WaterKind> {
        let state = self.world.get(pos);
        self.water_kinds
            .get(state.raw() as usize)
            .copied()
            .flatten()
    }
    fn lava(&self, pos: Pos) -> Option<crate::fluid::WaterKind> {
        let state = self.world.get(pos);
        self.lava_kinds
            .get(state.raw() as usize)
            .copied()
            .flatten()
    }
    fn bubble(&self, pos: Pos) -> Option<bool> {
        let state = self.world.get(pos);
        self.bubble_kinds
            .get(state.raw() as usize)
            .copied()
            .flatten()
    }
    fn is_air(&self, pos: Pos) -> bool {
        self.world.get(pos) == StateId::AIR
    }
    fn is_bubble_column_top(&self, pos: Pos) -> bool {
        let state = self.world.get(pos);
        if state == StateId::AIR {
            return true;
        }
        let id = state.raw() as usize;
        if self.water_kinds.get(id).copied().flatten().is_some() {
            return false;
        }
        let has_shape = self.shapes.get(id).is_some_and(|s| !s.parts.is_empty());
        let solid = self.solidity.get(id).copied().unwrap_or(false);
        !has_shape && !solid
    }
    fn is_cactus(&self, pos: Pos) -> bool {
        let state = self.world.get(pos);
        self.shapes
            .get(state.raw() as usize)
            .is_some_and(|s| s.cactus)
    }
    fn find_supporting_block(&self, pos: [f64; 3], min: [f64; 3], max: [f64; 3]) -> Option<Pos> {
        if !min.iter().all(|v| v.is_finite()) || !max.iter().all(|v| v.is_finite()) {
            return None;
        }
        const EPSILON: f64 = 1.0e-7;
        let x0 = (min[0] + EPSILON).floor() as i32;
        let x1 = (max[0] - EPSILON).floor() as i32;
        let y0 = (min[1] + EPSILON).floor() as i32;
        let y1 = (max[1] - EPSILON).floor() as i32;
        let z0 = (min[2] + EPSILON).floor() as i32;
        let z1 = (max[2] - EPSILON).floor() as i32;
        let mut best: Option<(f64, Pos)> = None;
        for x in x0..=x1 {
            for y in y0..=y1 {
                for z in z0..=z1 {
                    let cell = Pos::new(x, y, z);
                    let id = self.world.get(cell).raw() as usize;
                    if id == 0 {
                        continue;
                    }
                    let base = [f64::from(x), f64::from(y), f64::from(z)];
                    let hits = if let Some(shape) = self.shapes.get(id).filter(|s| !s.parts.is_empty()) {
                        shape.parts.iter().any(|(lo, hi)| {
                            lo[0] + base[0] < max[0]
                                && hi[0] + base[0] > min[0]
                                && lo[1] + base[1] < max[1]
                                && hi[1] + base[1] > min[1]
                                && lo[2] + base[2] < max[2]
                                && hi[2] + base[2] > min[2]
                        })
                    } else if self.solidity.get(id).copied().unwrap_or(false) {
                        let h = f64::from(self.heights.get(id).copied().unwrap_or(1.0));
                        base[0] < max[0]
                            && base[0] + 1.0 > min[0]
                            && base[1] < max[1]
                            && base[1] + h > min[1]
                            && base[2] < max[2]
                            && base[2] + 1.0 > min[2]
                    } else {
                        false
                    };
                    if hits {
                        let dx = pos[0] - (base[0] + 0.5);
                        let dy = pos[1] - (base[1] + 0.5);
                        let dz = pos[2] - (base[2] + 0.5);
                        let d2 = dx * dx + dy * dy + dz * dz;
                        if best.is_none_or(|(bd, _)| d2 < bd) {
                            best = Some((d2, cell));
                        }
                    }
                }
            }
        }
        best.map(|(_, cell)| cell)
    }
    fn movement_factor_at(&self, pos: [f64; 3], supporting: Option<Pos>) -> f64 {
        if self.shapes.is_empty() {
            return 1.0;
        }
        let feet = Pos::new(
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        );
        if self
            .shapes
            .get(self.world.get(feet).raw() as usize)
            .is_some_and(|s| s.slow)
        {
            return f64::from(0.4_f32);
        }
        let below_y = (pos[1] - f64::from(0.500001_f32)).floor() as i32;
        let below = match supporting {
            Some(sup) => Pos::new(sup.x, below_y, sup.z),
            None => Pos::new(feet.x, below_y, feet.z),
        };
        if self
            .shapes
            .get(self.world.get(below).raw() as usize)
            .is_some_and(|s| s.slow)
        {
            f64::from(0.4_f32)
        } else {
            1.0
        }
    }
    fn solid_height(&self, pos: Pos) -> f64 {
        let state = self.world.get(pos);
        f64::from(
            self.heights
                .get(state.raw() as usize)
                .copied()
                .unwrap_or(1.0),
        )
    }
    fn legacy_move_gate(&self) -> bool {
        !self.shapes.is_empty() && matches!(self.data_version, Some(..=4556))
    }
    fn legacy_cart_physics(&self) -> bool {
        !self.shapes.is_empty()
    }
    fn physics_origin(&self) -> [f64; 3] {
        self.physics_origin
    }
    fn movement_factor(&self, pos: [f64; 3]) -> f64 {
        if !self.shapes.is_empty() {
            for y in [pos[1], pos[1] - 0.5000001] {
                let cell = Pos::new(
                    pos[0].floor() as i32,
                    y.floor() as i32,
                    pos[2].floor() as i32,
                );
                if self
                    .shapes
                    .get(self.world.get(cell).raw() as usize)
                    .is_some_and(|s| s.slow)
                {
                    return f64::from(0.4_f32);
                }
            }
        }
        1.0
    }
    fn has_partial_shapes(&self) -> bool {
        !self.shapes.is_empty()
    }
    fn collision_slices(&self, pos: Pos, axis: usize) -> &[crate::piston::ShapeBox] {
        let id = self.world.get(pos).raw() as usize;
        self.shapes.get(id).map_or(&[], |shape| &shape.slices[axis])
    }
    fn clip_block_axis(&self, min: [f64; 3], max: [f64; 3], axis: usize, mut delta: f64) -> f64 {
        if delta == 0.0 || delta.is_nan() {
            return delta;
        }
        const EPSILON: f64 = 1.0e-7;
        let [a, b] = match axis {
            0 => [1, 2],
            1 => [0, 2],
            _ => [0, 1],
        };
        let mut sweep_min = min;
        let mut sweep_max = max;
        if delta > 0.0 {
            sweep_max[axis] += delta;
        } else {
            sweep_min[axis] += delta;
        }
        let lo = |v: f64| (v + EPSILON).floor() as i32;
        let hi = |v: f64| (v - EPSILON).floor() as i32;
        let partial = !self.shapes.is_empty();
        let bmin = self.world.bounds().min;
        let bmax = self.world.bounds().max;
        let cx0 = lo(sweep_min[0]).max(bmin.x);
        let cx1 = hi(sweep_max[0]).min(bmax.x);
        let cy0 = lo(sweep_min[1]).max(bmin.y);
        let cy1 = hi(sweep_max[1]).min(bmax.y);
        let cz0 = lo(sweep_min[2]).max(bmin.z);
        let cz1 = hi(sweep_max[2]).min(bmax.z);

        let states = self.world.states_slice();
        let sx = self.world.size_x();
        let layer = self.world.layer_stride();
        let origin_axis = self.physics_origin[axis];

        // Pass 1: core swept cells in cache-friendly Y -> Z -> X order.
        // Inlined directly (no closure call overhead per cell). Resting
        // entities hit the supporting floor/wall here and return `0.0`
        // immediately without scanning the 1-block partial-shape halo.
        if cx0 <= cx1 && cy0 <= cy1 && cz0 <= cz1 {
            for y in cy0..=cy1 {
                let y_base = (y - bmin.y) as usize * layer;
                let fy = f64::from(y);
                for z in cz0..=cz1 {
                    let z_base = y_base + (z - bmin.z) as usize * sx;
                    let fz = f64::from(z);
                    for x in cx0..=cx1 {
                        let id = states[z_base + (x - bmin.x) as usize].raw() as usize;
                        if id == 0 {
                            continue;
                        }
                        if partial {
                            if let Some(shape) = self.shapes.get(id) {
                                let pieces = &shape.slices[axis];
                                if !pieces.is_empty() {
                                    let fx = f64::from(x);
                                    let lmin = [min[0] - fx, min[1] - fy, min[2] - fz];
                                    let lmax = [max[0] - fx, max[1] - fy, max[2] - fz];
                                    delta = crate::entity::clip_boxes(
                                        lmin, lmax, axis, delta, pieces,
                                    );
                                    if delta == 0.0 {
                                        return 0.0;
                                    }
                                    continue;
                                }
                            }
                        }
                        if !self.solidity.get(id).copied().unwrap_or(false) {
                            continue;
                        }
                        let fx = f64::from(x);
                        let block_min = [fx, fy, fz];
                        let h = f64::from(self.heights.get(id).copied().unwrap_or(1.0));
                        let block_max = [fx + 1.0, fy + h, fz + 1.0];
                        if partial
                            && (min[axis] + origin_axis + delta.min(0.0)
                                >= block_max[axis] + origin_axis
                                || max[axis] + origin_axis + delta.max(0.0)
                                    <= block_min[axis] + origin_axis)
                            {
                                continue;
                            }
                        if !(min[a] + EPSILON < block_max[a]
                            && max[a] - EPSILON > block_min[a]
                            && min[b] + EPSILON < block_max[b]
                            && max[b] - EPSILON > block_min[b])
                        {
                            continue;
                        }
                        if delta > 0.0 {
                            let gap = block_min[axis] - max[axis];
                            if gap >= -EPSILON && gap < delta {
                                delta = gap.max(0.0);
                            }
                        } else {
                            let gap = block_max[axis] - min[axis];
                            if gap <= EPSILON && gap > delta {
                                delta = gap.min(0.0);
                            }
                        }
                        if delta == 0.0 {
                            return 0.0;
                        }
                    }
                }
            }
        }

        // Pass 2: 1-cell partial-shape halo (only when `partial && delta != 0.0`).
        // Full cubes and unit-bounded shapes outside the core swept box can
        // never intersect `[sweep_min + EPSILON, sweep_max - EPSILON]`, so
        // only cells with `shape.protrudes` (fences, non-short piston heads)
        // need testing here.
        if partial {
            let hx0 = lo(sweep_min[0]).saturating_sub(1).max(bmin.x);
            let hx1 = hi(sweep_max[0]).saturating_add(1).min(bmax.x);
            let hy0 = lo(sweep_min[1]).saturating_sub(1).max(bmin.y);
            let hy1 = hi(sweep_max[1]).saturating_add(1).min(bmax.y);
            let hz0 = lo(sweep_min[2]).saturating_sub(1).max(bmin.z);
            let hz1 = hi(sweep_max[2]).saturating_add(1).min(bmax.z);
            if hx0 <= hx1 && hy0 <= hy1 && hz0 <= hz1 {
                for y in hy0..=hy1 {
                    let y_in = y >= cy0 && y <= cy1;
                    let y_base = (y - bmin.y) as usize * layer;
                    let fy = f64::from(y);
                    for z in hz0..=hz1 {
                        let yz_in = y_in && z >= cz0 && z <= cz1;
                        let z_base = y_base + (z - bmin.z) as usize * sx;
                        let fz = f64::from(z);
                        for x in hx0..=hx1 {
                            if yz_in && x >= cx0 && x <= cx1 {
                                continue;
                            }
                            let id = states[z_base + (x - bmin.x) as usize].raw() as usize;
                            if id == 0 {
                                continue;
                            }
                            let Some(shape) = self.shapes.get(id) else {
                                continue;
                            };
                            if !shape.protrudes {
                                continue;
                            }
                            let pieces = &shape.slices[axis];
                            if pieces.is_empty() {
                                continue;
                            }
                            let fx = f64::from(x);
                            let lmin = [min[0] - fx, min[1] - fy, min[2] - fz];
                            let lmax = [max[0] - fx, max[1] - fy, max[2] - fz];
                            delta = crate::entity::clip_boxes(lmin, lmax, axis, delta, pieces);
                            if delta == 0.0 {
                                return 0.0;
                            }
                        }
                    }
                }
            }
        }
        delta
    }
    fn is_web(&self, pos: Pos) -> bool {
        let state = self.world.get(pos);
        self.webs
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(false)
    }
    fn rail(&self, pos: Pos) -> Option<crate::minecart::Rail> {
        let state = self.world.get(pos);
        self.rails.get(state.raw() as usize).copied().flatten()
    }
    fn is_conductor(&self, pos: Pos) -> bool {
        let state = self.world.get(pos);
        self.conductors
            .get(state.raw() as usize)
            .copied()
            .unwrap_or(false)
    }
}

/// Why a run stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The requested number of ticks completed.
    Completed,
    /// Nothing remained scheduled.
    Quiescent,
    /// The tick budget ran out before quiescence.
    BudgetExhausted,
    /// The block-events phase chained past [`MAX_EVENT_CHAIN`].
    ///
    /// Surfaced rather than swallowed: it means either a pathological build or a
    /// defect in our event handling, and both need to be seen.
    EventChainLimit,
    /// An interaction encountered at runtime needs unimplemented behaviour.
    /// See [`Simulation::refusal`] for the cause.
    Unsupported,
}

/// A block event that executed and succeeded during [`Phase::BlockEvents`].
///
/// Opt-in via [`Simulation::set_record_block_events`] so interactive hosts
/// (e.g. Fabric) can forward exact vanilla `ClientboundBlockEventPacket`s for
/// smooth client-side piston animations at zero cost during headless / warp runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedBlockEvent {
    /// Block position where the event fired.
    pub pos: Pos,
    /// Block state at `pos` when the event was dispatched.
    pub state: StateId,
    /// Vanilla event ID (e.g. `0` = extend, `1` = contract, `2` = drop).
    pub id: u8,
    /// Vanilla event parameter (e.g. `Dir as u8`, matching MC 3D direction index).
    pub param: u8,
}

/// One block a piston is currently carrying between two cells.
///
/// The presentable view of a [`PendingMove`] that has a
/// [`Sweep`](crate::piston::Sweep): where it came from, what it looks like, and
/// the tick window it occupies. See [`Simulation::moving_blocks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovingBlock {
    /// The cell the block is travelling toward, and where it will be written.
    pub to: Pos,
    /// The cell it left, one step back along [`travel`](Self::travel).
    ///
    /// Given rather than left to the caller: a piston move is exactly one
    /// block, but "exactly one block, backwards along the sweep" is the sort of
    /// rule five bindings would each restate and one of them would get wrong.
    pub from: Pos,
    /// The state that lands at [`to`](Self::to) — the block being carried, not
    /// the `moving_piston` placeholder standing in for it.
    pub state: StateId,
    /// The state to *draw* travelling, which is [`state`](Self::state) for
    /// everything except a retracting piston's own square: there the body
    /// stays where it is and a `piston_head` comes home, so what lands and
    /// what moves are different blocks. See
    /// [`PendingMove::carried`](crate::behaviour::PendingMove::carried).
    ///
    pub carried: StateId,
    /// [`carried`](Self::carried) with a piston arm's `short=true`, or `None`
    /// if it is not an arm.
    ///
    /// The game draws a moving head **shortened while it is within half a
    /// block of its body** and full length beyond that — otherwise the shaft
    /// visibly passes through the back of the piston as it comes home.
    /// `PistonHeadRenderer` writes that as `SHORT = progress <= 0.5` when
    /// extending and `SHORT = progress >= 0.5` when retracting: one rule read
    /// from each end, since an extension travels away from the base and a
    /// retraction back to it. Which form to use is the mover's call — it holds
    /// the sub-tick progress — but the state is the engine's to name.
    pub carried_short: Option<StateId>,
    /// A state occupying [`to`](Self::to) for the duration of the move — the
    /// retracting piston's body, and `None` for every other move, whose
    /// destination is genuinely empty until it arrives.
    pub remains: Option<StateId>,
    /// The direction of travel.
    pub travel: Dir,
    /// Whether the piston is pushing (`true`) or pulling back (`false`).
    pub extending: bool,
    /// The tick the stroke was dispatched on.
    pub started_on: u64,
    /// The tick the block is written at [`to`](Self::to).
    ///
    /// A consumer animating the move should retire it here and not on a
    /// wall-clock timer: the landing is the simulation's decision, and any
    /// other clock will eventually disagree with it.
    pub lands_on: u64,
    /// Whether this is the piston's own square — the head sliding out of a base
    /// that stays put, rather than a block being carried.
    pub source_piston: bool,
}

/// A saved simulation state.
///
/// Opaque by design — a checkpoint is a value to hand back to
/// [`Simulation::restore`], not something to inspect or mutate.
#[derive(Debug, Clone, PartialEq)]
pub struct Checkpoint {
    tick: u64,
    tickers: Vec<Pos>,
    world: World,
    ticks: TickQueue,
    fluids: TickQueue,
    events: EventQueue,
    moves: Vec<PendingMove>,
    toggles: Vec<(Pos, u64)>,
    comparator_out: crate::behaviour::ComparatorOutputs,
    inventories: crate::inventory::InventoryMap,
    hopper_state: crate::behaviour::HopperMap,
    command_powered: std::collections::HashMap<Pos, bool>,
    item_entities: crate::entity::ItemEntities,
    minecarts: Vec<crate::minecart::MinecartState>,
    tnts: Vec<crate::explosion::PrimedTnt>,
    bodies: Vec<crate::entity::EntityInstance>,
    arrows: Vec<crate::projectiles::ArrowState>,
    wind_charges: Vec<crate::projectiles::WindChargeState>,
    breeze_ai: std::collections::HashMap<u32, crate::projectiles::BreezeAiState>,
    players: std::collections::HashMap<[i32; 4], crate::projectiles::VirtualPlayer>,
}

/// A controllable, deterministic simulation of a bounded region.
///
/// Not `Clone`: it owns trait-object behaviours, which cannot be duplicated
/// meaningfully. Duplicating a *run* is what [`Checkpoint`] is for, and that
/// carries the mutable state rather than the behaviour table — which is
/// immutable once built anyway.
/// Cached per-body entity registry metadata `(entity_id, dims, hard_collides, obstructs_cart)`.
pub(super) type BodyMeta = (u32, Option<(f64, f64)>, bool, bool);

/// Reusable scratch buffers and persistent 3D `(X, Y, Z)` spatial index for
/// `displace_entities_by_pistons` so ticks with many moving pistons and
/// stationary bodies avoid rebuilding buckets, heap allocs, and `EntityTable` lookups.
#[derive(Debug, Default)]
pub(super) struct PistonDisplaceScratch {
    pub sweeps: Vec<(usize, Pos, crate::Sweep, f64, bool, StateId)>,
    pub body_pos_cache: Vec<[f64; 3]>,
    pub body_bucket: Vec<u32>,
    pub body_dims: Vec<Option<(f64, f64)>>,
    /// Per-body cached `(entity_id, dims, hard_collides, obstructs_cart)` to
    /// eliminate repeated `EntityTable::get` string lookups in `refresh_bodies`.
    pub body_meta: Vec<BodyMeta>,
    pub grid_buckets: Vec<Vec<usize>>,
    /// 1-bit-per-bucket occupancy bitset mirroring `grid_buckets` so empty
    /// 4×4×4 cells reject in 1 L1 word load instead of touching 24B `Vec` headers.
    pub grid_nonempty: Vec<u64>,
    pub shove_obstacles: Vec<([f64; 3], [f64; 3])>,
    pub rider_indices: Vec<usize>,
    pub grid_valid: bool,
    pub grid_all_frozen: bool,
    pub grid_edit_gen: u64,
    pub grid_bodies_len: usize,
    pub grid_min_bx: i32,
    pub grid_last_bx: i32,
    pub grid_min_by: i32,
    pub grid_last_by: i32,
    pub grid_min_bz: i32,
    pub grid_last_bz: i32,
    pub grid_ny: usize,
    pub grid_nz: usize,
    pub margin_xz_lo: f64,
    pub margin_xz_hi: f64,
    pub margin_y_lo: f64,
    pub margin_y_hi: f64,
    pub env_min: [f64; 3],
    pub env_max: [f64; 3],
}

/// The runtime: a world, its behaviours, its queues and its logs.
#[derive(Debug)]
pub struct Simulation {
    registry: StateRegistry,
    world: World,
    ticks: TickQueue,
    /// Scheduled fluid ticks — vanilla's separate queue, drained in
    /// `Phase::FluidTicks`.
    fluids: TickQueue,
    events: EventQueue,
    behaviours: BehaviourTable,
    /// States encountered during a tick with no registered behaviour.
    ///
    /// Accumulated during dispatch, where the table cannot be mutated, and folded
    /// back in by [`Simulation::unknown_report`].
    unknown_seen: Vec<StateId>,
    /// Entries queued during the current dispatch (`addedThisLayer`).
    updates: Vec<crate::behaviour::UpdateEntry>,
    /// The collector's stack of in-flight entries (`CollectingNeighborUpdater`).
    pending: Vec<crate::behaviour::UpdateEntry>,
    /// Deferred writes awaiting their block-entities phase.
    moves: Vec<PendingMove>,
    moving_phase_scratch: MovingPhaseScratch,
    piston_displace_scratch: PistonDisplaceScratch,
    /// Torch toggle history for burnout, pruned as it ages out.
    toggles: Vec<(Pos, u64)>,
    /// Stored comparator output strengths; vanilla's ComparatorBlockEntity.
    comparator_out: crate::behaviour::ComparatorOutputs,
    /// Container contents by position; vanilla's inventory block entities.
    inventories: crate::inventory::InventoryMap,
    /// Every position holding a block entity, contents modelled or not.
    block_entities: std::collections::HashSet<Pos, crate::pos::PosBuildHasher>,
    /// Per-hopper cooldown and tick bookkeeping.
    hopper_state: crate::behaviour::HopperMap,
    /// Command-block programs by position — see [`Simulation::set_command`].
    commands: std::collections::HashMap<Pos, crate::behaviour::CommandProgram>,
    /// Command blocks' last-seen powered flags, for rising-edge detection.
    command_powered: std::collections::HashMap<Pos, bool>,
    /// `randomTickSpeed`: attempts per 4096-block volume per tick; 0 = off.
    random_tick_speed: u8,
    /// The random source feeding random-tick position picks. Reset by
    /// [`Simulation::set_rng_seed`] so a seeded run replays exactly.
    random_rng: crate::rng::JavaRandom,
    /// Cells drawn this tick whose block reacts to random ticks.
    random_hits: Vec<Pos>,
    /// The compiled engine has not got to this tick's random ticks yet.
    #[cfg(feature = "live-wire-plans")]
    random_ticks_owed: bool,
    /// The world's item entities.
    item_entities: crate::entity::ItemEntities,
    /// Full-cube collision, indexed by `StateId`; see [`Simulation::set_physics_tables`].
    solidity: Vec<bool>,
    /// Block friction, indexed by `StateId`.
    frictions: Vec<f32>,
    /// Solid collision-box heights, indexed by `StateId`.
    heights: Vec<f32>,
    /// Measured partial shapes when the source uses the 1.20 collision grid.
    shapes: Vec<crate::collision::Shape>,
    physics_origin: [f64; 3],
    /// Cobwebs, indexed by `StateId`.
    webs: Vec<bool>,
    /// Precomputed projectile collider shapes & flags, indexed by `StateId`.
    colliders: Vec<crate::projectiles::ProjectileStateMeta>,
    /// True whenever `bodies`, `minecarts`, or falling blocks changed since the last `refresh_bodies`.
    bodies_dirty: bool,
    /// Monotonic counter bumped whenever an entity is spawned, displaced, or
    /// restored, paired with `world.state_gen()` (for cart/body physics) and
    /// `world.inv_gen()` (for hopper carts and hoppers) to detect exact
    /// fixed-point rest states.
    entity_edit_gen: u64,
    cart_physics_rest_gen: Option<(u64, u64)>,
    hopper_cart_rest_gen: Option<(u64, u64, u64)>,
    tickers_rest_gen: Option<(u64, u64, u64)>,
    /// Cached subset of `tickers` that can actually do work when no entities,
    /// minecarts, creaking hearts, or active jukeboxes exist. Rebuilt only when
    /// `(inv_gen, tickers.len())` changes or a hopper cools down.
    hot_tickers: Vec<Pos>,
    hot_tickers_key: Option<(u64, usize)>,
    has_hopper_carts: bool,
    has_tnt_minecarts: bool,
    has_egg_layers: bool,
    has_hard_colliding_bodies: bool,
    has_cart_blocking_bodies: bool,
    has_riders: bool,
    /// Water per state, indexed by `StateId`; see [`Simulation::set_fluid_tables`].
    water_kinds: Vec<Option<crate::fluid::WaterKind>>,
    /// Precomputed `waterlogged=true` -> `waterlogged=false` lookup table
    /// indexed by `StateId::raw()` for O(1) piston landing without string work.
    dry_waterlogged: Vec<Option<StateId>>,
    lava_kinds: Vec<Option<crate::fluid::WaterKind>>,
    /// Bubble columns per state (`Some(drag_down)`), indexed by `StateId`.
    bubble_kinds: Vec<Option<bool>>,
    /// Rails per state, indexed by `StateId`; see [`Simulation::set_rail_tables`].
    rails: Vec<Option<crate::minecart::Rail>>,
    /// Redstone conductivity per state, for the powered-rail launch check.
    conductors: Vec<bool>,
    /// The world's minecarts, in spawn order.
    minecarts: Vec<crate::minecart::MinecartState>,
    tnts: Vec<crate::explosion::PrimedTnt>,
    /// Every entity that is a hitbox and nothing else, in spawn order — the
    /// record doors' frozen fireballs, their villagers and boats, and the
    /// passengers riding their nan carts.
    ///
    /// One collection, not two: a standing body and a passenger differ in how
    /// they come by a position ([`crate::entity::BodyPhysics`]) and in nothing
    /// else, and splitting them into two `Vec`s of differently-shaped tuples
    /// meant every question — what is its box, does it stop a cart, does a
    /// piston shove it — had to be asked twice.
    ///
    /// Wherever order is observable the two are still walked in two passes,
    /// standing bodies before passengers, because that is the order the
    /// entity-box view was built in and a trace reads the same way.
    bodies: Vec<crate::entity::EntityInstance>,
    arrows: Vec<crate::projectiles::ArrowState>,
    wind_charges: Vec<crate::projectiles::WindChargeState>,
    breeze_ai: std::collections::HashMap<u32, crate::projectiles::BreezeAiState>,
    players: std::collections::HashMap<[i32; 4], crate::projectiles::VirtualPlayer>,
    /// Boundary-exited entities captured immediately on the exact tick they
    /// cross outside `world.sim_bounds()` so multi-tick fast batches never
    /// overshoot them into empty margin air.
    pending_exited_items: Vec<ExitedItem>,
    pending_exited_minecarts: Vec<ExitedMinecart>,
    pending_exited_arrows: Vec<ExitedArrow>,
    /// Which version's `Entity.load` Motion handling the authored spawns run
    /// under. See [`crate::motion`] — it decides whether a nan cart exists.
    motion_semantics: crate::motion::MotionSemantics,
    /// Authored passenger seats changed independently of motion loading.
    data_version: Option<i32>,
    experimental_minecarts: bool,
    /// Entities whose box entered a *retracting* piston's sweep.
    ///
    /// `(tick, entity id)`, appended and never cleared within a run. A tripwire
    /// from when retraction was unmodelled: extension displacement was measured
    /// and implemented ([`piston_entity.json`]) while `piston_pull.json`'s
    /// sub-0.03 displacements, not uniformly backwards, had no model here.
    /// All three retraction geometries are measured and implemented now — see
    /// `Simulation::piston_push` — so nothing appends to this and it stays
    /// empty, including on the record 3x3 door, which used to name six. Kept
    /// rather than deleted because the next geometry that turns out not to be
    /// covered should be reported the same way, not guessed at: a non-zero
    /// value means a run leaned on behaviour we do not reproduce.
    ///
    /// [`piston_entity.json`]: crate::sim::Simulation::piston_retract_contacts
    retract_contacts: Vec<(u64, u32)>,
    /// Boxes a moving piston carried an entity *through* this tick, before the
    /// step's own correction and before collision clipped it: `(id, min, max)`.
    ///
    /// A piston shove is not a jump from one settled box to another. Vanilla
    /// calls `entity.move(MoverType.PISTON, …)` with the whole step, then pushes
    /// the entity back out of the piston's block — and `entityInside` fires at
    /// the far position, before the correction. That intermediate box is
    /// invisible in an entity log, which only prints settled positions, but it
    /// is perfectly visible in a **pressure plate's block state**, and the
    /// record 3x3 door is built on exactly that: `piston_head_transient` and
    /// `piston_plate_clip` power a light weighted plate on the retraction tick
    /// while the fireball's settled box never comes within 0.08 of the plate's
    /// touch box, and `plate_reach_flush` proves the same fireball parked there
    /// never presses it.
    ///
    /// Filled by [`Simulation::displace_entities_by_pistons`] and consumed in
    /// the same call, so it never outlives the tick that made it.
    piston_probes: Vec<(u32, [f64; 3], [f64; 3])>,
    /// `Entity.pistonDeltas`: how far each entity has already been carried by
    /// pistons this tick, per axis.
    ///
    /// `Entity.limitPistonMovement` clamps the *running total* of a tick's
    /// piston displacements to ±[`crate::piston::PISTON_MAX_STEP`] per axis and
    /// zeroes a residual under 1e-5, so two strokes shoving one entity in the
    /// same tick compose through this and not by addition — the "combination of
    /// two laws" the record door's captures kept being 0.02 away from. Cleared
    /// at the top of [`Simulation::displace_entities_by_pistons`], which is the
    /// once-a-tick that `pistonDeltasGameTime` implements in vanilla.
    piston_deltas: std::collections::HashMap<u32, [f64; 3]>,
    /// Last emitted position and a live mark for the current pass.
    entity_snapshot: std::collections::HashMap<u32, ([f64; 3], bool)>,
    /// Recorded entity events, when recording is enabled.
    ent_log: Option<Vec<(u64, EntityEvent)>>,
    /// Ticking block entities, in registration order.
    ///
    /// Vanilla's `tickBlockEntities` walks its list in insertion order — for a
    /// placed structure, block order. Only hoppers register so far. Blocks with
    /// block entities cannot be pushed, so the list is stable during a run.
    tickers: Vec<Pos>,
    /// Recorded block changes, when recording is enabled.
    log: Option<Vec<BlockChange>>,
    /// Recorded container-slot changes, when recording is enabled.
    inv_log: Option<Vec<crate::behaviour::InventoryChange>>,
    /// Recorded update deliveries, when update recording is enabled.
    ///
    /// Separate from [`Simulation::record`] because it is far larger — several
    /// updates per block change — and only a propagation view wants it.
    upd_log: Option<Vec<crate::behaviour::UpdateRecord>>,
    /// The log kept after recording was switched off, so that stopping the
    /// recorder does not destroy what it recorded. `None` while recording.
    upd_saved: Option<Vec<crate::behaviour::UpdateRecord>>,
    /// Rich run recording, independently opt-in from the conformance log.
    timeline: Option<crate::timeline::TimelineRecorder>,
    /// Opt-in recording of executed block events for real-time client animation sync.
    record_block_events: bool,
    recorded_block_events: Vec<RecordedBlockEvent>,
    /// The phase currently executing, `None` between ticks.
    phase: Option<Phase>,
    /// Whether a tick's phase walk is currently executing.
    ///
    /// Dispatches outside of one — settling a freshly placed structure, a block
    /// broken or clicked from the control surface — are *boundary* actions: they
    /// happen in the server loop where the game time still reads the last
    /// completed tick, and anything they schedule fires one tick sooner than an
    /// in-phase schedule would. See [`TickCtx::boundary`].
    in_tick: bool,
    /// Where block entities actually tick, when narrower than the world.
    ///
    /// Vanilla freezes block entities outside the block-ticking chunk area: a
    /// moving piston pushed across that edge stays a `moving_piston` placeholder
    /// indefinitely — and, being immovable, it then *blocks* further pushes.
    /// Captured with the manual engine, whose flying machine crosses a chunk
    /// border after two steps and stops dead against its own frozen blocks.
    /// `None` means the whole world ticks.
    ticking: Option<Bounds>,
    tick: u64,
    /// The state to return to on [`Simulation::reset`].
    ///
    /// Held from construction so `reset` is exactly "as loaded" rather than
    /// "as I last remembered to snapshot".
    initial: Checkpoint,
    /// Optional compiled tick-accurate redstone engine for static logic regions.
    #[cfg(feature = "live-wire-plans")]
    compiled_tick: Option<Box<crate::compiled_tick::CompiledTickEngine>>,
    /// Set once compilation structurally declines a build to avoid retries.
    #[cfg(feature = "live-wire-plans")]
    compiled_tick_rejected: bool,
    /// Suppresses internal `CompiledTickEngine` while an external Cranelift JIT
    /// partition (`HybridTickGraph`) owns the static logic islands.
    #[cfg(feature = "live-wire-plans")]
    compiled_tick_suppressed: bool,
    /// Remaining dynamically-quiet ticks before retrying compiled execution
    /// after a dynamic piston/boundary bailout (adaptive hybrid re-entry).
    #[cfg(feature = "live-wire-plans")]
    compiled_tick_cooldown: u32,
    /// Exponential backoff counter for repeated short-lived boundary bailouts.
    #[cfg(feature = "live-wire-plans")]
    compiled_tick_bails: u8,
    /// Consecutive clean ticks completed by the active compiled engine.
    #[cfg(feature = "live-wire-plans")]
    compiled_tick_clean_ticks: u32,
    /// Total times the simulation compiled or re-entered compiled execution.
    #[cfg(feature = "live-wire-plans")]
    compiled_tick_compiles: u64,
    /// True when all block-entity tickers (hoppers) are proven idle so compiled
    /// ticks skip `Phase::BlockEntities` in O(1).
    #[cfg(feature = "live-wire-plans")]
    compiled_hoppers_idle: bool,
    /// True when the most recent compiled graph had >4096 nodes, so piston
    /// bursts use a longer recompile cooldown instead of thrashing.
    #[cfg(feature = "live-wire-plans")]
    compiled_tick_large: bool,
    /// Scratch buffers for hybrid compiled-boundary tracking (zero alloc).
    #[cfg(feature = "live-wire-plans")]
    hybrid_changed_scratch: Vec<(Pos, StateId, StateId)>,
    #[cfg(feature = "live-wire-plans")]
    hybrid_invs_scratch: Vec<Pos>,
    #[cfg(feature = "live-wire-plans")]
    hybrid_comps_scratch: Vec<Pos>,
    #[cfg(feature = "live-wire-plans")]
    hybrid_blocked_scratch: Vec<(Pos, crate::pos::Dir, crate::behaviour::UpdateKind)>,
    #[cfg(feature = "live-wire-plans")]
    hybrid_due_scratch: Vec<crate::schedule::ScheduledTick>,
    /// Positions where a dynamic topology mutation previously escaped the
    /// static piston/dispenser pocket; included in `D_CORE` on re-entry.
    #[cfg(feature = "live-wire-plans")]
    compiled_dynamic_zone: std::collections::HashSet<Pos, crate::pos::PosBuildHasher>,
    /// Positions previously toggled via `place_block` (redstone_block <-> inert)
    /// storing `(off_state, on_state)` so `CompiledTickEngine` compiles them as
    /// dynamic `ExternalSource` nodes.
    #[cfg(feature = "live-wire-plans")]
    compiled_dynamic_sources:
        std::collections::HashMap<Pos, (StateId, StateId), crate::pos::PosBuildHasher>,
}


impl Simulation {
    /// A new simulation over `bounds`, all air.
    pub fn new(bounds: Bounds) -> Self {
        let world = World::new(bounds);
        let initial = Checkpoint {
            tickers: Vec::new(),
            tick: 0,
            world: world.clone(),
            ticks: TickQueue::new(),
            fluids: TickQueue::new(),
            events: EventQueue::new(),
            moves: Vec::new(),
            toggles: Vec::new(),
            comparator_out: Default::default(),
            inventories: Default::default(),
            hopper_state: Default::default(),
            command_powered: std::collections::HashMap::new(),
            item_entities: crate::entity::ItemEntities::default(),
            minecarts: Vec::new(),
            tnts: Vec::new(),
            bodies: Vec::new(),
            arrows: Vec::new(),
            wind_charges: Vec::new(),
            breeze_ai: std::collections::HashMap::new(),
            players: std::collections::HashMap::new(),
        };
        Self {
            block_entities: std::collections::HashSet::with_hasher(crate::pos::PosBuildHasher),
            registry: StateRegistry::new(),
            world,
            ticks: TickQueue::new(),
            fluids: TickQueue::new(),
            events: EventQueue::new(),
            behaviours: BehaviourTable::new(),
            unknown_seen: Vec::new(),
            updates: Vec::new(),
            pending: Vec::new(),
            moves: Vec::new(),
            moving_phase_scratch: MovingPhaseScratch::default(),
            piston_displace_scratch: PistonDisplaceScratch::default(),
            toggles: Vec::new(),
            comparator_out: Default::default(),
            inventories: Default::default(),
            hopper_state: Default::default(),
            commands: std::collections::HashMap::new(),
            command_powered: std::collections::HashMap::new(),
            random_tick_speed: 0,
            random_rng: crate::rng::JavaRandom::new(0),
            random_hits: Vec::new(),
            #[cfg(feature = "live-wire-plans")]
            random_ticks_owed: false,
            item_entities: crate::entity::ItemEntities::default(),
            solidity: Vec::new(),
            frictions: Vec::new(),
            heights: Vec::new(),
            shapes: Vec::new(),
            physics_origin: [0.0; 3],
            webs: Vec::new(),
            colliders: Vec::new(),
            bodies_dirty: false,
            entity_edit_gen: 1,
            cart_physics_rest_gen: None,
            hopper_cart_rest_gen: None,
            tickers_rest_gen: None,
            hot_tickers: Vec::new(),
            hot_tickers_key: None,
            has_hopper_carts: false,
            has_tnt_minecarts: false,
            has_egg_layers: false,
            has_hard_colliding_bodies: false,
            has_cart_blocking_bodies: false,
            has_riders: false,
            water_kinds: Vec::new(),
            dry_waterlogged: Vec::new(),
            lava_kinds: Vec::new(),
            bubble_kinds: Vec::new(),
            rails: Vec::new(),
            conductors: Vec::new(),
            minecarts: Vec::new(),
            tnts: Vec::new(),
            bodies: Vec::new(),
            arrows: Vec::new(),
            wind_charges: Vec::new(),
            breeze_ai: std::collections::HashMap::new(),
            players: std::collections::HashMap::new(),
            pending_exited_items: Vec::new(),
            pending_exited_minecarts: Vec::new(),
            pending_exited_arrows: Vec::new(),
            motion_semantics: crate::motion::MotionSemantics::default(),
            data_version: None,
            experimental_minecarts: false,
            retract_contacts: Vec::new(),
            piston_probes: Vec::new(),
            piston_deltas: std::collections::HashMap::new(),
            entity_snapshot: std::collections::HashMap::new(),
            ent_log: None,
            tickers: Vec::new(),
            log: None,
            inv_log: None,
            upd_log: None,
            upd_saved: None,
            timeline: None,
            record_block_events: false,
            recorded_block_events: Vec::new(),
            phase: None,
            in_tick: false,
            ticking: None,
            tick: 0,
            initial,
            #[cfg(feature = "live-wire-plans")]
            compiled_tick: None,
            #[cfg(feature = "live-wire-plans")]
            compiled_tick_rejected: false,
            #[cfg(feature = "live-wire-plans")]
            compiled_tick_suppressed: false,
            #[cfg(feature = "live-wire-plans")]
            compiled_tick_cooldown: 0,
            #[cfg(feature = "live-wire-plans")]
            compiled_tick_bails: 0,
            #[cfg(feature = "live-wire-plans")]
            compiled_tick_clean_ticks: 0,
            #[cfg(feature = "live-wire-plans")]
            compiled_tick_compiles: 0,
            #[cfg(feature = "live-wire-plans")]
            compiled_hoppers_idle: false,
            #[cfg(feature = "live-wire-plans")]
            compiled_tick_large: false,
            #[cfg(feature = "live-wire-plans")]
            hybrid_changed_scratch: Vec::new(),
            #[cfg(feature = "live-wire-plans")]
            hybrid_invs_scratch: Vec::new(),
            #[cfg(feature = "live-wire-plans")]
            hybrid_comps_scratch: Vec::new(),
            #[cfg(feature = "live-wire-plans")]
            hybrid_blocked_scratch: Vec::new(),
            #[cfg(feature = "live-wire-plans")]
            hybrid_due_scratch: Vec::new(),
            #[cfg(feature = "live-wire-plans")]
            compiled_dynamic_zone: std::collections::HashSet::with_hasher(
                crate::pos::PosBuildHasher,
            ),
            #[cfg(feature = "live-wire-plans")]
            compiled_dynamic_sources: std::collections::HashMap::with_hasher(
                crate::pos::PosBuildHasher,
            ),
        }
    }

    /// Restrict block-entity ticking to `bounds`.
    ///
    /// A pending move whose position lies outside never resolves — the
    /// placeholder freezes in place exactly as a block entity in a
    /// loaded-but-not-ticking chunk does. Needed to conform against captures,
    /// whose ticking area ends at a chunk border the capture harness chose.
    /// Note that frozen pending moves also keep [`Simulation::is_quiescent`]
    /// false, so bounded runs should use [`Simulation::run`].
    pub fn set_ticking_bounds(&mut self, bounds: Bounds) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.ticking = Some(bounds);
    }

    /// Set the collision and friction tables, indexed by `StateId`.
    ///
    /// Built by `vanilla::physics_tables` after every state is interned. Item
    /// physics reads these; without them everything but air is vacuum.
    pub fn set_physics_tables(
        &mut self,
        solidity: Vec<bool>,
        frictions: Vec<f32>,
        heights: Vec<f32>,
        webs: Vec<bool>,
    ) {
        self.refresh_collision_shapes();
        self.colliders = crate::projectiles::build_collider_table(&self.registry, &solidity);
        self.solidity = solidity;
        self.frictions = frictions;
        self.heights = heights;
        self.webs = webs;
    }

    /// Set the fluid tables, indexed by `StateId`.
    ///
    /// Built by `vanilla::fluid_tables` after every state is interned. Item
    /// buoyancy, currents and bubble columns read these; without them water is
    /// scenery.
    pub fn set_fluid_tables(
        &mut self,
        water_kinds: Vec<Option<crate::fluid::WaterKind>>,
        bubble_kinds: Vec<Option<bool>>,
    ) {
        let mut dry = vec![None; water_kinds.len()];
        for (raw, kind) in water_kinds.iter().enumerate() {
            if kind.is_some() {
                let id = StateId(raw as u16);
                if let Some(desc) = self.registry.descriptor(id) {
                    if desc.contains("waterlogged=true") {
                        let dry_desc = desc.replace("waterlogged=true", "waterlogged=false");
                        dry[raw] = self.registry.get(&dry_desc);
                    }
                }
            }
        }
        self.water_kinds = water_kinds;
        self.dry_waterlogged = dry;
        self.bubble_kinds = bubble_kinds;
    }

    /// Set the rail and conductor tables, indexed by `StateId`.
    ///
    /// Built by `vanilla::rail_tables`. Cart physics reads these.
    /// The lava-per-state table — [`crate::vanilla::lava_table`]. Optional:
    /// a wiring recipe that never simulates an entity in lava can skip it.
    pub fn set_lava_table(&mut self, lava_kinds: Vec<Option<crate::fluid::WaterKind>>) {
        self.lava_kinds = lava_kinds;
    }

    /// Set the per-state rail and rail-conductor tables, indexed by `StateId`.
    pub fn set_rail_tables(
        &mut self,
        rails: Vec<Option<crate::minecart::Rail>>,
        conductors: Vec<bool>,
    ) {
        self.rails = rails;
        self.conductors = conductors;
    }

    /// Seed the vanilla random source (`LegacyRandomSource`'s LCG).
    ///
    /// Behaviours that jitter — dispense trajectories, dispenser slot choice,
    /// destroy drops — draw from it in a fixed order, so a seeded run is
    /// exactly reproducible. An egg dispenser or laying chicken selects seed
    /// zero by default. Without a seed the engine otherwise uses each
    /// distribution's mean, which is what the conformance goldens compare
    /// against. Matching a live server draw-for-draw is out of scope: a real
    /// `ServerLevel.random` is shared with the whole world.
    pub fn set_rng_seed(&mut self, seed: i64) {
        self.item_entities.rng = Some(crate::rng::JavaRandom::new(seed));
        self.item_entities.escape_rng = Some(crate::rng::JavaRandom::new(seed));
        if let Some(rng) = &mut self.item_entities.wire_orientation {
            *rng = crate::rng::JavaRandom::new(seed);
        }
        self.random_rng = crate::rng::JavaRandom::new(seed);
    }

    /// Discard baby chicks hatched from thrown eggs if they escape their target
    /// block instead of refusing the simulation (used for live server regions).
    pub fn set_allow_ambient_chicks(&mut self, allow: bool) {
        self.item_entities.allow_ambient_chicks = allow;
    }

    /// `randomTickSpeed`: how many random-tick attempts each 4096-block
    /// volume gets per tick (vanilla's default is 3; gametest environments
    /// set their own). Zero — the default — disables the pass entirely, so
    /// existing corpora never pay for it.
    ///
    /// Position selection is an approximation: vanilla draws per 16³ chunk
    /// section with one packed `nextInt`, this draws three bounded ints
    /// uniformly over the world box. The *rate* matches; the exact cells and
    /// draw order do not, so a seeded run is reproducible against itself but
    /// not against a vanilla capture. Cells are drawn only once a block that
    /// reacts to random ticks (ice) is registered.
    pub fn set_random_ticks(&mut self, speed: u8) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.random_tick_speed = speed;
    }

    /// The world coordinate of the structure origin. Vanilla updates an
    /// absolute double before computing the gap to the next cart. Rebasing
    /// the sum can change whether a fall of exactly 0.04 counts as clipped.
    pub fn set_physics_origin(&mut self, origin: Pos) {
        self.physics_origin = [origin.x, origin.y, origin.z].map(f64::from);
    }

    /// Select the save's motion loader and seat offsets before spawning entities.
    pub fn set_data_version(&mut self, version: i32) {
        self.data_version = Some(version);
        self.item_entities.data_version = Some(version);
        if version != 4058 {
            self.experimental_minecarts = false;
            self.item_entities.wire_orientation = None;
        }
        if !self.solidity.is_empty() {
            self.refresh_collision_shapes();
        }
        self.set_motion_semantics(crate::motion::MotionSemantics::for_data_version(version));
    }

    /// Select 24w33a's opt-in off-rail contact model. The structure reader
    /// rejects experiments on other versions and experimental rail layouts.
    pub fn set_experimental_minecarts(&mut self, enabled: bool) {
        self.experimental_minecarts = enabled && self.data_version == Some(4058);
    }

    /// Select 24w33a's isolated-wire notifications. Connected networks
    /// require the full experimental propagation algorithm and refuse.
    pub fn set_experimental_redstone(&mut self, enabled: bool) {
        self.item_entities.wire_orientation = (enabled && self.data_version == Some(4058))
            .then(|| crate::rng::JavaRandom::new(0));
    }

    fn refresh_collision_shapes(&mut self) {
        // These versions have measured collision grids. The voxel partitions
        // are versioned independently of visible shape bounds.
        self.shapes = if matches!(self.data_version, Some(3465..)) {
            crate::collision::shapes(&self.registry)
        } else {
            Vec::new()
        };
    }

    /// Which version's `Entity.load` Motion handling authored spawns use.
    ///
    /// Set from the save's own DataVersion. Whoever loads a world knows it;
    /// the engine cannot, and guessing would decide whether a nan cart exists.
    pub fn set_motion_semantics(&mut self, semantics: crate::motion::MotionSemantics) {
        self.motion_semantics = semantics;
    }

    /// The Motion-load path this simulation is running under.
    ///
    /// Readable so that a door which only works under one of them cannot look
    /// identical to a door that works under both.
    pub fn motion_semantics(&self) -> crate::motion::MotionSemantics {
        self.motion_semantics
    }

    /// Entities that touched a **retracting** piston's sweep, as
    /// `(tick, entity id)`.
    ///
    /// Non-empty means the run depended on behaviour this engine does not
    /// model — see the field docs on `retract_contacts` and
    /// `tools/gametest/captures/piston_pull.entities.log`. Empty means no
    /// entity was ever in a retracting arm's way, which is a real answer
    /// rather than an absence of instrumentation.
    pub fn piston_retract_contacts(&self) -> &[(u64, u32)] {
        &self.retract_contacts
    }

    /// Register a ticking block entity at `pos`.
    ///
    /// Order matters and is preserved: it is vanilla's `tickBlockEntities`
    /// insertion order, which decides which of two hoppers moves first.
    ///
    /// A furnace only counts when it has something to smelt or a hopper beside
    /// it that could change that; others join when their contents call for it.
    pub fn add_block_entity_ticker(&mut self, pos: Pos) {
        let state = self.world.get(pos);
        if self.behaviours.get(state).is_some_and(|b| b.name() == "furnace") {
            self.at_boundary(|_, ctx| crate::components::Furnace::wake(ctx, pos));
            let beside_hopper = crate::pos::UPDATE_ORDER.iter().any(|&dir| {
                let beside = self.world.get(pos.offset(dir));
                self.behaviours.get(beside).is_some_and(|b| b.name() == "hopper")
            });
            if !beside_hopper {
                return;
            }
        }
        if !self.tickers.contains(&pos) {
            self.tickers.push(pos);
            self.hot_tickers_key = None;
        }
    }

    /// The behaviour table.
    pub fn behaviours(&self) -> &BehaviourTable {
        &self.behaviours
    }

    /// The behaviour table, for registering block behaviour.
    pub fn behaviours_mut(&mut self) -> &mut BehaviourTable {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        &mut self.behaviours
    }

    /// A report of every block state encountered without a behaviour, or `None`.
    ///
    /// **Check this before trusting a result.** A contraption containing one
    /// unimplemented component simulates that component as nothing and produces a
    /// plausible, wrong answer — which is the one failure mode that would quietly
    /// undermine this whole project.
    pub fn unknown_report(&mut self) -> Option<String> {
        let seen = std::mem::take(&mut self.unknown_seen);
        for state in seen {
            self.behaviours.note_unsupported(state);
        }
        self.behaviours.note_unknown_in(&self.world);
        self.behaviours.unknown_report(&self.registry)
    }

    /// Treat the current state as the baseline that [`Simulation::reset`] returns to.
    ///
    /// Call this after loading a structure, so `reset` means "back to the loaded
    /// build" rather than "back to an empty region".
    pub fn mark_initial(&mut self) {
        self.initial = self.checkpoint();
    }

    /// The number of **completed** ticks, i.e. the index of the tick that will
    /// run next.
    ///
    /// The distinction matters and is a classic source of off-by-one errors in
    /// timing work: a tick scheduled for tick 4 fires *during* tick 4, and once
    /// tick 4 has finished this reads **5**. So after running a contraption to
    /// quiescence, this is one greater than the last tick on which anything
    /// happened — not the tick the last event occurred on.
    /// The block ticks this simulation has pending, as `(fires on, position)`.
    pub fn pending_ticks(&self) -> Vec<(u64, Pos)> {
        #[cfg(feature = "live-wire-plans")]
        if let Some(eng) = &self.compiled_tick {
            let mut out = eng.pending_ticks();
            if !self.ticks.is_empty() {
                out.extend(self.ticks.pending());
                out.sort_by_key(|&(t, _)| t);
            }
            return out;
        }
        self.ticks.pending()
    }

    /// The block events queued for the next block-events phase, in order.
    pub fn pending_events(&self) -> Vec<(Pos, u8)> {
        self.events.peek().iter().map(|e| (e.pos, e.id)).collect()
    }

    /// The number of ticks run so far.
    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    /// Every block a piston currently has in flight.
    ///
    /// The engine's own answer to the question a renderer otherwise guesses at.
    /// A block change says only that a cell became a `moving_piston`
    /// placeholder; it does not say which block set off, which cell it left,
    /// or which tick it arrives — so a consumer that reconstructs strokes from
    /// the change stream is reimplementing [`crate::piston`] downstream of it,
    /// and its animation lands on a different clock from the simulation's.
    /// Every artefact that follows (a block drawn twice, a gap where one
    /// should be, a piston head shearing off the block it pushes) is that
    /// disagreement made visible.
    ///
    /// Deferred writes with no [`Sweep`](crate::piston::Sweep) are not here:
    /// those are delayed *writes*, not blocks in motion, and nothing travels.
    pub fn moving_blocks(&self) -> Vec<MovingBlock> {
        self.moves
            .iter()
            .filter_map(|m| {
                let sweep = m.sweep?;
                Some(MovingBlock {
                    to: m.pos,
                    from: m.pos.offset(sweep.travel.opposite()),
                    state: m.state,
                    carried: m.carried,
                    carried_short: m.carried_short,
                    remains: m.remains,
                    travel: sweep.travel,
                    extending: sweep.extending,
                    started_on: m.started_on,
                    lands_on: m.resolve_on,
                    source_piston: m.source_piston,
                })
            })
            .collect()
    }

    /// Whether any block collision box intrudes into the given inclusive
    /// cells at the current tick boundary. Uses the simulation's physics
    /// tables, including piston motion and (on 1.20) partial shapes. A box
    /// touching the outside of the aperture is clear. Excludes entities.
    pub fn has_block_collision(&self, cells: Bounds) -> bool {
        let min = [cells.min.x, cells.min.y, cells.min.z].map(f64::from);
        let max = [cells.max.x, cells.max.y, cells.max.z].map(|v| f64::from(v) + 1.0);
        let intersects = |(lo, hi): crate::piston::ShapeBox| {
            (0..3).all(|axis| lo[axis] < max[axis] && hi[axis] > min[axis])
        };
        if self
            .blocks_in_flight_to_ordinary_motion()
            .into_iter()
            .any(intersects)
        {
            return true;
        }
        // Include neighbours with a shape outside the unit cell (fence,
        // piston arm). Intersect the search with the simulated world.
        let world = self.world.bounds();
        let range = |a: i32, b: i32, lo: i32, hi: i32| {
            a.saturating_sub(1).max(lo)..=b.saturating_add(1).min(hi)
        };
        for x in range(cells.min.x, cells.max.x, world.min.x, world.max.x) {
            for y in range(cells.min.y, cells.max.y, world.min.y, world.max.y) {
                for z in range(cells.min.z, cells.max.z, world.min.z, world.max.z) {
                    let cell = Pos::new(x, y, z);
                    let state = self.world.get(cell);
                    if state == StateId::AIR {
                        continue;
                    }
                    let origin = [x, y, z].map(f64::from);
                    for &(mut lo, mut hi) in self.carried_shape(state) {
                        for axis in 0..3 {
                            lo[axis] += origin[axis];
                            hi[axis] += origin[axis];
                        }
                        if intersects((lo, hi)) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    /// The block storage.
    pub fn world(&self) -> &World {
        &self.world
    }

    /// The block storage, mutably.
    ///
    /// Writing here does not schedule updates — it is for loading a structure
    /// and for tests. Once behaviour exists, in-tick changes must go through the
    /// tick context so neighbour updates happen.
    pub fn world_mut(&mut self) -> &mut World {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.world.clear_entity_watch();
        self.cart_physics_rest_gen = None;
        self.hopper_cart_rest_gen = None;
        self.tickers_rest_gen = None;
        self.hot_tickers_key = None;
        &mut self.world
    }

    /// Restrict internal simulation writes, neighbor/shape dispatches,
    /// scheduled ticks, and block events to `bounds`. Cells outside `bounds`
    /// form a read-only pinned external halo owned by the host world.
    pub fn set_sim_bounds(&mut self, bounds: Option<Bounds>) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.world.set_sim_bounds(bounds);
    }

    #[inline(always)]
    pub(crate) fn invalidate_entity_sleep(&mut self) {
        self.entity_edit_gen = self.entity_edit_gen.wrapping_add(1);
        self.world.clear_entity_watch();
        self.cart_physics_rest_gen = None;
        self.hopper_cart_rest_gen = None;
        self.tickers_rest_gen = None;
        self.hot_tickers_key = None;
    }

    /// Populate `world.entity_watch` with the full collision, rail, hopper-cart,
    /// entityInside and basin neighborhood of every live cart and body so block
    /// writes outside this zone do not wake sleeping entity physics.
    pub(crate) fn rebuild_entity_watch(&mut self) {
        self.world.begin_entity_watch();
        for cart in &self.minecarts {
            if cart.removed || !cart.pos.iter().all(|v| v.is_finite()) {
                continue;
            }
            let (min, max) = crate::minecart::cart_aabb(cart.pos);
            let lo = Pos::new(
                (min[0].floor() as i32).saturating_sub(1),
                (min[1].floor() as i32).saturating_sub(2),
                (min[2].floor() as i32).saturating_sub(1),
            );
            let hi = Pos::new(
                (max[0].floor() as i32).saturating_add(1),
                (cart.pos[1] + 1.5).floor().max(max[1].floor() + 1.0) as i32,
                (max[2].floor() as i32).saturating_add(1),
            );
            self.world.watch_entity_box(lo, hi);
        }
        for i in 0..self.bodies.len() {
            let Some(pos) = self.body_position(&self.bodies[i]) else {
                continue;
            };
            let Some((min, max)) = self.bodies[i].bounds(pos) else {
                continue;
            };
            let lo = Pos::new(
                min[0].floor() as i32 - 1,
                min[1].floor() as i32 - 2,
                min[2].floor() as i32 - 1,
            );
            let hi = Pos::new(
                max[0].floor() as i32 + 1,
                max[1].floor() as i32 + 1,
                max[2].floor() as i32 + 1,
            );
            self.world.watch_entity_box(lo, hi);
        }
    }

    /// Whether the dust at `pos` lies as its surroundings do not justify, as a saved world may
    /// have it, and turns at its next shape update. `false` for anything else.
    #[cfg(feature = "live-wire-plans")]
    pub fn dust_is_bent(&self, pos: Pos) -> bool {
        self.behaviours.vanilla_rules().is_some_and(|rules| {
            let code = rules.wire_shape_code_of(self.world.get(pos));
            code < 81 && crate::wire::BentWire::find(&rules, &self.world, pos, code).is_some()
        })
    }

    /// Whether neither updates nor time ever do anything to `state`.
    pub fn is_inert(&self, state: StateId) -> bool {
        self.behaviours.flags_of(state) & crate::behaviour::FLAG_INERT != 0
    }

    /// Listen for changes in cells next to logic that another engine runs, in
    /// place of any earlier such watch.
    ///
    /// `class` sorts states by id into kinds that make no difference to that
    /// logic. Each group of cells comes with a mask, and one of its cells counts
    /// as changed when its class does and the old or the new one shares a bit with
    /// the mask. States beyond the end of `class` have every bit. Writes through
    /// [`world_mut`](Self::world_mut) count too.
    pub fn watch_cells(&mut self, watched: [(&[Pos], u16); 4], class: Vec<u16>) {
        self.world.watch_cells(watched, class);
    }

    /// Whether any cell of [`watch_cells`](Self::watch_cells) has changed since.
    pub fn watched_cells_changed(&self) -> bool {
        self.world.watched_cells_changed()
    }

    /// End the watch. The cells that changed, each listed once.
    pub fn unwatch_cells(&mut self) -> Vec<Pos> {
        self.world.unwatch_cells()
    }

    /// Drain dirty 256-cell page indices from [`World`] without dropping an
    /// active live-compiled tick engine.
    pub fn drain_dirty_pages(&mut self, visit: impl FnMut(usize)) -> bool {
        self.world.drain_dirty_pages(visit)
    }

    /// Drain dirty comparator positions from [`World`] without dropping an
    /// active live-compiled tick engine.
    pub fn drain_dirty_comparators(&mut self, out: &mut Vec<Pos>) {
        self.world.drain_dirty_comparators(out);
    }

    /// The state registry.
    pub fn registry(&self) -> &StateRegistry {
        &self.registry
    }

    /// Stored block-entity output strengths. Includes 15 at the position of
    /// each playing jukebox for the duration of its song.
    ///
    /// A comparator emits its block-entity strength, not its block state —
    /// so any power query made outside a tick (a conduction trace, a
    /// diagnostic) needs this map to read comparators truthfully.
    pub fn comparator_outputs(&self) -> &crate::behaviour::ComparatorOutputs {
        &self.comparator_out
    }

    /// The state registry, mutably, for interning while loading.
    pub fn registry_mut(&mut self) -> &mut StateRegistry {
        &mut self.registry
    }

    /// Registry and world together, for loaders that must intern while writing.
    pub fn registry_and_world_mut(&mut self) -> (&mut StateRegistry, &mut World) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        (&mut self.registry, &mut self.world)
    }

    /// Schedule a block tick, as a block would.
    pub fn schedule_tick(&mut self, pos: Pos, delay: u64, priority: TickPriority) {
        self.ticks.schedule(pos, self.tick, delay, priority);
    }

    /// Queue a block event for this tick's block-events phase.
    pub fn queue_event(&mut self, event: BlockEvent) {
        self.events.push(event);
    }

    /// Enable or disable recording of executed block events during
    /// [`Phase::BlockEvents`]. Kept `false` by default for zero overhead during
    /// headless / warp runs; interactive hosts enable it at `<= 2x` / paused to
    /// forward vanilla `ClientboundBlockEventPacket`s for smooth piston motion.
    pub fn set_record_block_events(&mut self, enabled: bool) {
        self.record_block_events = enabled;
        if !enabled {
            self.recorded_block_events.clear();
        }
    }

    /// Drain all executed block events recorded since the last drain.
    pub fn drain_recorded_block_events(
        &mut self,
    ) -> std::vec::Drain<'_, RecordedBlockEvent> {
        self.recorded_block_events.drain(..)
    }

    /// The first unsupported runtime interaction. Steps stay stopped until
    /// a reset or restore to a checkpoint predating the refusal.
    pub fn refusal(&self) -> Option<&str> {
        self.item_entities.refusal.as_deref()
    }

    /// Whether anything is scheduled.
    ///
    /// Quiescence is the natural stopping condition for timing a contraption:
    /// run until the build stops doing anything.
    pub fn is_quiescent(&self) -> bool {
        #[cfg(feature = "live-wire-plans")]
        let compiled_quiet = self
            .compiled_tick
            .as_ref()
            .is_none_or(|eng| eng.is_quiescent());
        #[cfg(not(feature = "live-wire-plans"))]
        let compiled_quiet = true;
        compiled_quiet && self.ticks.is_empty() && self.only_block_ticks_left()
    }

    /// Whether no gate is about to switch: [quiescent](Self::is_quiescent), or
    /// all that is scheduled are comparators that change strength and stay on.
    ///
    /// A comparator subtracting its own output does that for ever, so a build
    /// containing one never becomes quiescent.
    pub fn is_settled(&self) -> bool {
        self.is_quiescent()
            || self.only_block_ticks_left()
                && self.pending_ticks().iter().all(|&(_, pos)| {
                    self.comparator_out.get(&pos).is_some_and(|&v| v > 0)
                        && self.behaviours.comparator_at(self.world.get(pos)).is_some_and(|c| {
                            let (world, outs) = (&self.world, &self.comparator_out);
                            c.output_strength(world, outs, &self.inventories, &self.minecarts, pos)
                                > 0
                        })
                })
    }

    fn only_block_ticks_left(&self) -> bool {
        self.fluids.is_empty()
            && self.events.is_empty()
            && self.moves.is_empty()
            && self.world.jukebox_ticks.is_empty()
            && self.item_entities.eggs.is_empty()
            && self.item_entities.falling.is_empty()
            && self.world.working.is_empty()
            && self.refusal().is_none()
            && !self.bodies.iter().any(|body| matches!(
                body.physics,
                crate::entity::BodyPhysics::Chick { .. }
                    | crate::entity::BodyPhysics::Hen { .. }
                    | crate::entity::BodyPhysics::Rider { egg_lay_time: Some(_), .. }
            ))
    }

    /// Set the container contents at `pos`, as loading a structure does.
    /// Seed a comparator's stored output strength, as a saved build carries it.
    ///
    /// `ComparatorBlockEntity.outputSignal` is what the comparator emits until
    /// it re-evaluates, and a schematic saved mid-cycle carries it. Without
    /// this every loaded comparator starts at zero — true of a freshly placed
    /// one, false of a saved one.
    /// Give the command block at `pos` its program.
    ///
    /// Parsed from the block's `Command` NBT at load — see
    /// [`crate::vanilla::parse_command`] for the supported subset. A command
    /// block with no program still powers on and off; it just runs nothing,
    /// like an unparseable command in game.
    pub fn set_command(&mut self, pos: Pos, program: crate::behaviour::CommandProgram) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        self.commands.insert(pos, program);
    }

    /// Recent redstone-torch turn-offs as `(position, tick)`: the history a
    /// torch burns out on. May include entries already outside the window.
    pub fn recent_torch_toggles(&self) -> &[(Pos, u64)] {
        &self.toggles
    }

    /// Add a torch turn-off that happened `age` ticks before the last completed
    /// tick, for an engine handing its torches back.
    pub fn record_torch_toggle(&mut self, pos: Pos, age: u64) {
        if let Some(at) = self.tick.checked_sub(age + 1) {
            let place = self.toggles.partition_point(|&(_, t)| t <= at);
            self.toggles.insert(place, (pos, at));
        }
    }

    /// Set the stored output signal of the comparator at `pos` (its
    /// `OutputSignal` block-entity value), or what the lectern there reads as.
    pub fn set_comparator_output(&mut self, pos: Pos, strength: u8) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        let block = self.registry.descriptor(self.world.get(pos)).unwrap_or("");
        if crate::state::block_name(block) == "minecraft:lectern" {
            let mut book = crate::inventory::Inventory::empty(0);
            book.blocked_slots = strength.into();
            self.inventories.insert(pos, book);
            self.world.bump_inv_gen();
            return;
        }
        self.comparator_out.insert(pos, strength);
        self.world.mark_dirty_comparator(pos);
        self.world.bump_gen();
    }

    /// Record that `pos` holds a block entity. `placeInWorld` calls
    /// `BlockEntity.setChanged` on each of these, so the placement pass has to
    /// know about them even when we model nothing of their contents.
    pub fn mark_block_entity(&mut self, pos: Pos) {
        self.block_entities.insert(pos);
    }

    /// Give the container at `pos` its contents, and record it as a block
    /// entity.
    pub fn set_inventory(&mut self, pos: Pos, inventory: crate::inventory::Inventory) {
        #[cfg(feature = "live-wire-plans")]
        self.flush_and_drop_compiled();
        if crate::vanilla::measured_egg_version(self.data_version)
            && inventory.stacks.iter().any(|s| crate::vanilla::is_projectile_egg(&s.id))
            && self.registry.descriptor(self.world.get(pos)).is_some_and(|d| d.starts_with("minecraft:dispenser["))
        {
            self.item_entities.egg_rng();
        }
        self.block_entities.insert(pos);
        let slots = inventory.slots;
        let before = self.inventories.insert(pos, inventory);
        self.world.bump_inv_gen();
        if matches!(slots, 3 | crate::inventory::SHELF_SLOTS) {
            let before = before.unwrap_or_else(|| crate::inventory::Inventory::empty(slots));
            self.at_boundary(|_, ctx| crate::components::contents_replaced(ctx, pos, &before));
            self.propagate();
        }
    }

    /// The container contents at `pos`, if any.
    pub fn inventory(&self, pos: Pos) -> Option<&crate::inventory::Inventory> {
        self.inventories.get(&pos)
    }

    /// All container inventories in the simulation.
    pub fn inventories(&self) -> &crate::inventory::InventoryMap {
        &self.inventories
    }

    /// What a comparator facing `pos` reads there (`getAnalogOutputSignal`), or
    /// `None` for a block it reads as ordinary power.
    pub fn analog_signal(&self, pos: Pos) -> Option<u8> {
        use crate::components::PowerSource;
        let rules = self.behaviours.vanilla_rules()?;
        rules.analog_signal(&self.world, &self.inventories, &self.minecarts, pos)
    }

    /// Whether the build has a sculk sensor, which hears what blocks do.
    pub fn has_sculk_sensor(&self) -> bool {
        self.behaviours.any_listeners
            && self.world.iter_non_air().any(|(_, state)| {
                self.behaviours.get(state).is_some_and(|b| b.hears_vibrations())
            })
    }

    /// The plain rails that turn with their power: those with three others
    /// around them.
    pub fn rail_switches(&self) -> Vec<Pos> {
        let Some(rules) = self.behaviours.vanilla_rules() else {
            return Vec::new();
        };
        let rails = self.world.iter_non_air().filter(|&(_, state)| {
            self.behaviours.get(state).is_some_and(|b| b.name() == "rail")
        });
        rails
            .map(|(pos, _)| pos)
            .filter(|&pos| crate::rail_shape::is_switch(&rules, &self.world, pos))
            .collect()
    }

    /// Every cell water could still run into, blocks it washes away included.
    pub fn water_reach(&self) -> Vec<Pos> {
        let rules = self.behaviours.vanilla_rules();
        rules.map_or_else(Vec::new, |rules| crate::fluid::reach(rules.as_ref(), &self.world))
    }

    /// Whether the container at `pos` changes by itself: a furnace with
    /// something to do, or a crafter still showing its last craft.
    pub fn container_is_working(&self, pos: Pos) -> bool {
        self.world.working.contains_key(&pos)
    }

    /// Return to the state at construction, or at the last [`Simulation::mark_initial`].
    ///
    /// Delegates to [`Simulation::restore`], which drops any recording
    /// timeline for the same reason: rewinding past it would leave the
    /// change log describing a branch that no longer exists.
    pub fn reset(&mut self) {
        let initial = self.initial.clone();
        self.restore(&initial);
    }

}
