//! Per-block behaviour, and the registry that dispatches to it.
//!
//! # The shape of a behaviour
//!
//! [`BlockBehaviour`] is **synchronous**. That is a deliberate constraint rather
//! than an omission: the whole product is a simulation you can single-step,
//! checkpoint and rewind, and an async behaviour would mean a block could be
//! mid-await when a checkpoint is taken. Determinism and steppability come first.
//!
//! Every method has a default, so adding a block means implementing only what
//! that block actually does. A pressure plate that never reacts to a neighbour
//! does not need to say so.
//!
//! # Unknown blocks fail loudly
//!
//! The registry does **not** silently treat unregistered blocks as inert. This
//! project grows behaviour incrementally, and the failure mode that would quietly
//! ruin it is a contraption containing one unimplemented component that simulates
//! as air, produces a plausible-looking answer, and is wrong. So an encounter with
//! an unregistered block is recorded and surfaced — see
//! [`BehaviourTable::unknown`].
//!
//! Air is the sole exception, registered as genuinely inert.

use crate::pos::{Dir, Pos};
use crate::schedule::{BlockEvent, EventQueue, TickPriority, TickQueue};
use crate::state::{StateId, StateRegistry};
use crate::world::World;
use std::collections::BTreeSet;

/// One recorded block change, for comparison against a captured vanilla trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockChange {
    /// The tick it happened on.
    pub tick: u64,
    /// Where.
    pub pos: Pos,
    /// State before.
    pub from: StateId,
    /// State after.
    pub to: StateId,
}

/// One recorded container-slot change, the inventory analog of [`BlockChange`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryChange {
    /// The tick it happened on.
    pub tick: u64,
    /// The container.
    pub pos: Pos,
    /// Which slot.
    pub slot: u8,
    /// `(item id, count)` before, `None` for empty.
    pub from: Option<(String, u8)>,
    /// `(item id, count)` after.
    pub to: Option<(String, u8)>,
}

/// Per-hopper transfer state — vanilla's `HopperBlockEntity` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HopperState {
    /// `cooldownTime`: decremented each block-entity tick; transfers only run
    /// at zero or below.
    pub cooldown: i32,
    /// `tickedGameTime`: the last tick this hopper's block entity ran, signed
    /// so a hopper that has **never** ticked compares before tick 0. The
    /// destination-cooldown rule compares these across two hoppers, and the
    /// distinction decides cooldown 7 versus 8 on the very first tick.
    pub ticked_at: i64,
}

impl Default for HopperState {
    fn default() -> Self {
        Self {
            cooldown: 0,
            ticked_at: -1,
        }
    }
}

/// Each comparator's last emitted output strength, by position — vanilla's
/// `ComparatorBlockEntity.outputSignal`.
///
/// Emitted power genuinely depends on this: a comparator whose block state
/// says `powered=true` but whose (freshly placed) block entity still holds 0
/// emits **nothing**, which is exactly what a community door's placement
/// looks like before its first comparator tick.
pub type ComparatorOutputs = std::collections::HashMap<Pos, u8, crate::pos::PosBuildHasher>;

/// Per-hopper transfer state table, keyed by position with fast `Pos` hashing.
pub type HopperMap = std::collections::HashMap<Pos, HopperState, crate::pos::PosBuildHasher>;

/// Which of vanilla's two update callbacks a queued notification carries.
///
/// `Level.setBlock` sends **both**: `updateNeighborsAt` (→ `neighborChanged`,
/// how a piston notices power) and `updateNeighbourShapes` (→ `updateShape`,
/// how an **observer** notices a change — `ObserverBlock` overrides only
/// `updateShape`, and that is exactly why placement pulses observers while
/// leaving pistons alone).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    /// `neighborChanged`.
    Neighbor,
    /// `updateShape`.
    Shape,
}

#[inline(always)]
fn wire_center_pos(pos: Pos, code: usize) -> Pos {
    match code {
        0 => pos,
        1 => Pos::new(pos.x, pos.y - 1, pos.z),
        2 => Pos::new(pos.x, pos.y + 1, pos.z),
        3 => Pos::new(pos.x, pos.y, pos.z - 1),
        4 => Pos::new(pos.x, pos.y, pos.z + 1),
        5 => Pos::new(pos.x - 1, pos.y, pos.z),
        _ => Pos::new(pos.x + 1, pos.y, pos.z),
    }
}

#[derive(Debug, Clone)]
enum UpdateEntryRepr {
    Single {
        item: (Pos, Dir, UpdateKind),
        done: bool,
    },
    NeighborsAt {
        pos: Pos,
        cursor: u8,
    },
    NeighborsExcept {
        pos: Pos,
        skip: Dir,
        cursor: u8,
    },
    NeighborShapes {
        pos: Pos,
        cursor: u8,
    },
    OwnShapes {
        pos: Pos,
        cursor: u8,
    },
    /// Fused 7-center vanilla wire neighbor wave (`pos` + 6 orthogonal offsets
    /// in Java `HashSet` iteration order): bits `0..21` = 7 × 3-bit center codes,
    /// bits `21..24` = `center` (`0..=7`), bits `24..27` = `cursor` (`0..=6`).
    WireNeighbors {
        pos: Pos,
        packed: u32,
    },
    #[allow(clippy::type_complexity)]
    Custom(Box<(Vec<(Pos, Dir, UpdateKind)>, usize)>),
}

/// One collected neighbour-update entry — vanilla's `NeighborUpdates` unit.
///
/// An `updateNeighborsAt` call is one entry of up to six notifications run in
/// `UPDATE_ORDER`; `CollectingNeighborUpdater` runs entries depth-first:
/// entries queued while a notification dispatches run to completion (in call
/// order) before the current entry's remaining notifications. The driver's
/// `propagate` reproduces exactly that.
#[derive(Debug, Clone)]
pub struct UpdateEntry {
    repr: UpdateEntryRepr,
}

impl PartialEq for UpdateEntry {
    fn eq(&self, other: &Self) -> bool {
        match (&self.repr, &other.repr) {
            (
                UpdateEntryRepr::Single { item: a, done: da },
                UpdateEntryRepr::Single { item: b, done: db },
            ) => a == b && da == db,
            (
                UpdateEntryRepr::NeighborsAt { pos: a, cursor: ca },
                UpdateEntryRepr::NeighborsAt { pos: b, cursor: cb },
            ) => a == b && ca == cb,
            (
                UpdateEntryRepr::NeighborsExcept {
                    pos: a,
                    skip: sa,
                    cursor: ca,
                },
                UpdateEntryRepr::NeighborsExcept {
                    pos: b,
                    skip: sb,
                    cursor: cb,
                },
            ) => a == b && sa == sb && ca == cb,
            (
                UpdateEntryRepr::NeighborShapes { pos: a, cursor: ca },
                UpdateEntryRepr::NeighborShapes { pos: b, cursor: cb },
            ) => a == b && ca == cb,
            (
                UpdateEntryRepr::OwnShapes { pos: a, cursor: ca },
                UpdateEntryRepr::OwnShapes { pos: b, cursor: cb },
            ) => a == b && ca == cb,
            (
                UpdateEntryRepr::WireNeighbors { pos: a, packed: pa },
                UpdateEntryRepr::WireNeighbors { pos: b, packed: pb },
            ) => a == b && pa == pb,
            (
                UpdateEntryRepr::Custom(a),
                UpdateEntryRepr::Custom(b),
            ) => a.0.get(a.1..).unwrap_or(&[]) == b.0.get(b.1..).unwrap_or(&[]),
            _ => {
                let mut a = self.clone();
                let mut b = other.clone();
                loop {
                    match (a.next(), b.next()) {
                        (Some(x), Some(y)) if x == y => {}
                        (None, None) => return true,
                        _ => return false,
                    }
                }
            }
        }
    }
}

impl Eq for UpdateEntry {}

/// `MC_TICK_TRACE_UPDATES=1` — every neighbour update the engine asks for.
///
/// Logged where the update is *requested*, which is where the game logs its
/// own, so the two sequences line up call for call. Granularity is the call,
/// not the notification: one `neighbors_at` covers six neighbours.
#[inline(always)]
pub(crate) fn trace_update(kind: &str, pos: Pos) {
    if crate::diagnostics::trace_updates_enabled() {
        trace_update_slow(kind, pos);
    }
}

#[cold]
#[inline(never)]
fn trace_update_slow(kind: &str, pos: Pos) {
    eprintln!("[upd] {kind} {} {} {}", pos.x, pos.y, pos.z);
}

/// `MC_TICK_TRACE_WRITE=x,y,z[;...]` — every write landing on a position.
///
/// A divergence that is a *write* rather than an event is invisible in both the
/// event log and the notification log, and that is where these have been
/// hiding. This says who touched a block and with which flags.
#[inline(always)]
pub(crate) fn trace_write(kind: &str, pos: Pos, states: &StateRegistry, to: StateId) {
    if crate::diagnostics::trace_write_enabled() {
        trace_write_slow(kind, pos, states, to);
    }
}

#[cold]
#[inline(never)]
fn trace_write_slow(kind: &str, pos: Pos, states: &StateRegistry, to: StateId) {
    let Some(filter) = crate::diagnostics::trace_write() else {
        return;
    };
    let wanted = filter.to_string_lossy().split(';').any(|t| {
        let c: Vec<i32> = t.split(',').filter_map(|v| v.trim().parse().ok()).collect();
        c.len() == 3 && c[0] == pos.x && c[1] == pos.y && c[2] == pos.z
    });
    if wanted {
        eprintln!(
            "[write] {kind:<14} {} {} {} -> {}",
            pos.x,
            pos.y,
            pos.z,
            states.descriptor(to).unwrap_or("?")
        );
    }
}

#[cold]
#[inline(never)]
fn trace_notify_slow(tick: u64, pos: Pos, kind: UpdateKind, from: Dir, state: StateId, states: &StateRegistry) {
    if let Some(filter) = crate::diagnostics::trace_notify() {
        let filter = filter.to_string_lossy().to_string();
        let key = format!("{},{},{}", pos.x, pos.y, pos.z);
        if filter.split(';').any(|want| want.trim() == key) {
            eprintln!(
                "[t{tick}] notify ({key}) {kind:?} from {from:?}  {}",
                states.descriptor(state).unwrap_or("minecraft:air")
            );
        }
    }
}

#[cold]
#[inline(never)]
fn trace_sched_slow(tick: u64, pos: Pos, delay: u64, priority: TickPriority, boundary: bool) {
    if let Some(filter) = crate::diagnostics::trace_sched() {
        let wanted = filter.to_string_lossy().split(';').any(|t| {
            let c: Vec<i32> = t.split(',').filter_map(|n| n.trim().parse().ok()).collect();
            matches!(c[..], [x, y, z] if Pos::new(x, y, z) == pos)
        });
        if wanted {
            eprintln!(
                "[sched] t{tick} {:?} delay={delay} prio={priority:?} boundary={boundary}",
                (pos.x, pos.y, pos.z),
            );
        }
    }
}

#[cold]
#[inline(never)]
fn trace_event_queue_slow(tick: u64, pos: Pos, id: u8, block: StateId, states: &StateRegistry) {
    eprintln!(
        "[t{tick}] queue  {:?} id={id} on {}",
        (pos.x, pos.y, pos.z),
        states.descriptor(block).unwrap_or("?")
    );
}

impl UpdateEntry {
    /// An entry dispatching `items` in order.
    pub fn new(items: Vec<(Pos, Dir, UpdateKind)>) -> Self {
        Self {
            repr: UpdateEntryRepr::Custom(Box::new((items, 0))),
        }
    }

    /// A single-item notification entry without heap allocation.
    #[inline]
    pub(crate) fn single(pos: Pos, from: Dir, kind: UpdateKind) -> Self {
        Self {
            repr: UpdateEntryRepr::Single {
                item: (pos, from, kind),
                done: false,
            },
        }
    }

    /// One `updateNeighborsAtExceptFromFacing(pos, skip)` without heap allocation.
    #[inline]
    pub(crate) fn neighbors_except(pos: Pos, skip: Dir) -> Self {
        Self {
            repr: UpdateEntryRepr::NeighborsExcept {
                pos,
                skip,
                cursor: 0,
            },
        }
    }

    /// Fused 7-center vanilla wire neighbor wave without heap allocation.
    #[inline(always)]
    pub(crate) fn wire_neighbors(pos: Pos, order_21bit: u32) -> Self {
        Self {
            repr: UpdateEntryRepr::WireNeighbors {
                pos,
                packed: order_21bit & 0x001F_FFFF,
            },
        }
    }

    /// One `updateNeighborsAt(pos)`: the six neighbours in `UPDATE_ORDER`.
    #[inline]
    pub fn neighbors_at(pos: Pos) -> Self {
        trace_update("neighbors_at", pos);
        Self {
            repr: UpdateEntryRepr::NeighborsAt { pos, cursor: 0 },
        }
    }

    /// One `updateNeighbourShapes(pos)`: the six neighbours in
    /// `UPDATE_SHAPE_ORDER`, each hearing a shape update from this side.
    #[inline]
    pub fn neighbor_shapes(pos: Pos) -> Self {
        if crate::diagnostics::trace_updates_enabled() {
            for dir in crate::pos::UPDATE_SHAPE_ORDER {
                trace_update("shape", pos.offset(dir));
            }
        }
        Self {
            repr: UpdateEntryRepr::NeighborShapes { pos, cursor: 0 },
        }
    }

    /// `updateFromNeighbourShapes(pos)`: the block at `pos` hears a shape
    /// update from every side, in `UPDATE_SHAPE_ORDER`.
    #[inline]
    pub fn own_shapes(pos: Pos) -> Self {
        if crate::diagnostics::trace_updates_enabled() {
            for _ in crate::pos::UPDATE_SHAPE_ORDER {
                trace_update("shape", pos);
            }
        }
        Self {
            repr: UpdateEntryRepr::OwnShapes { pos, cursor: 0 },
        }
    }

    /// The next notification, if any.
    #[allow(clippy::should_implement_trait)]
    #[inline]
    pub fn next(&mut self) -> Option<(Pos, Dir, UpdateKind)> {
        match &mut self.repr {
            UpdateEntryRepr::Single { item, done } => {
                if *done {
                    None
                } else {
                    *done = true;
                    Some(*item)
                }
            }
            UpdateEntryRepr::NeighborsAt { pos, cursor } => {
                let idx = *cursor as usize;
                if idx >= 6 {
                    return None;
                }
                *cursor += 1;
                let dir = crate::pos::UPDATE_ORDER[idx];
                Some((pos.offset(dir), dir.opposite(), UpdateKind::Neighbor))
            }
            UpdateEntryRepr::NeighborsExcept { pos, skip, cursor } => {
                while (*cursor as usize) < 6 {
                    let dir = crate::pos::UPDATE_ORDER[*cursor as usize];
                    *cursor += 1;
                    if dir != *skip {
                        return Some((pos.offset(dir), dir.opposite(), UpdateKind::Neighbor));
                    }
                }
                None
            }
            UpdateEntryRepr::NeighborShapes { pos, cursor } => {
                let idx = *cursor as usize;
                if idx >= 6 {
                    return None;
                }
                *cursor += 1;
                let dir = crate::pos::UPDATE_SHAPE_ORDER[idx];
                Some((pos.offset(dir), dir.opposite(), UpdateKind::Shape))
            }
            UpdateEntryRepr::OwnShapes { pos, cursor } => {
                let idx = *cursor as usize;
                if idx >= 6 {
                    return None;
                }
                *cursor += 1;
                let dir = crate::pos::UPDATE_SHAPE_ORDER[idx];
                Some((*pos, dir, UpdateKind::Shape))
            }
            UpdateEntryRepr::WireNeighbors { pos, packed } => {
                let mut center = ((*packed >> 21) & 7) as usize;
                let mut cursor = ((*packed >> 24) & 7) as usize;
                if center >= 7 {
                    return None;
                }
                let code = ((*packed >> (center * 3)) & 7) as usize;
                let origin = wire_center_pos(*pos, code);
                let dir = crate::pos::UPDATE_ORDER[cursor];
                cursor += 1;
                if cursor >= 6 {
                    cursor = 0;
                    center += 1;
                }
                *packed =
                    (*packed & 0x001F_FFFF) | ((center as u32) << 21) | ((cursor as u32) << 24);
                Some((origin.offset(dir), dir.opposite(), UpdateKind::Neighbor))
            }
            UpdateEntryRepr::Custom(custom) => {
                let item = custom.0.get(custom.1).copied();
                custom.1 += 1;
                item
            }
        }
    }
}

/// A block write scheduled to land in a later tick's block-entities phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingMove {
    /// Where the write lands.
    pub pos: Pos,
    /// What it becomes.
    pub state: StateId,
    /// The state that is visibly *travelling*, which is not always the state
    /// that lands.
    ///
    /// Equal to [`state`](Self::state) for everything a piston carries. It
    /// differs for the one case vanilla's client singles out: a **retracting
    /// source piston**, where `PistonHeadRenderer.extractRenderState` puts a
    /// `piston_head` in the moving slot and draws the base separately. The
    /// piston body does not move when it retracts — its arm comes home — and a
    /// consumer given only the landing state slides the whole body a block.
    pub carried: StateId,
    /// [`carried`](Self::carried) with a piston arm's `short=true`, if it is
    /// one.
    ///
    /// The game draws a moving head shortened while it is within half a block
    /// of its body and full length beyond that, so a mover has to be able to
    /// pick. `None` for anything that is not a piston head.
    pub carried_short: Option<StateId>,
    /// A state that occupies `pos` for the whole move, if any.
    ///
    /// Vanilla's `base` slot: the retracting piston's own body, drawn
    /// `EXTENDED=true` and *outside* the interpolated translate that
    /// [`carried`](Self::carried) rides. `None` whenever the cell is simply
    /// empty until the move lands, which is every other move.
    pub remains: Option<StateId>,
    /// The tick that scheduled the write.
    ///
    /// Not used by the engine — [`resolve_on`](Self::resolve_on) is what it
    /// acts on. It is here because a *consumer* animating a move needs the
    /// window, not just its end: how far along a stroke is at tick `t` is
    /// `(t - started_on) / (resolve_on - started_on)`, and the alternative is
    /// every consumer assuming [`crate::piston::PISTON_MOVE_TICKS`] applies to
    /// a delay this struct deliberately leaves free.
    pub started_on: u64,
    /// The tick whose block-entities phase applies it.
    pub resolve_on: u64,
    /// `isSourcePiston`: the placeholder a piston writes over its *own* square —
    /// the head slot it is extending into, or its base while it retracts —
    /// rather than one carrying a block it pushes.
    ///
    /// It decides what an early `finalTick` lands. A move that runs to
    /// completion lands the moved state either way, but `finalTick` lands
    /// **air** for a source piston, and a retract that interrupts an extension
    /// goes through `finalTick`. Landing the head there instead leaves a piston
    /// head in a slot vanilla emptied, and that head then forwards every
    /// neighbour update it receives on to its base — updates vanilla never
    /// delivers.
    pub source_piston: bool,
    /// Which way the block is *travelling*, when a piston is carrying it.
    ///
    /// Extension moves toward the piston's facing, retraction away from it.
    /// `None` for a deferred write that is not a piston movement.
    ///
    /// Carried because a `moving_piston` is not only a delayed block write —
    /// while it is in flight its collision box sweeps forward, and entities in
    /// that sweep are shoved along. Without the direction the engine knows a
    /// block is moving but not which way, and cannot displace anything.
    /// See [`crate::piston::sweep_displacement`].
    pub sweep: Option<crate::piston::Sweep>,
}

/// What a behaviour is given when it runs.
///
/// Holds the world and the queues, but deliberately **not** the behaviour table:
/// a behaviour that could dispatch into other behaviours re-entrantly would make
/// ordering depend on call depth rather than on the phase, which is exactly what
/// this engine exists to get right.
/// What a [`TickCtx`] needs to deliver queued updates itself, rather than
/// handing them back to the driver when the handler returns.
///
/// `CollectingNeighborUpdater.addAndRun` runs its queue immediately when
/// nothing else is running it, and merely queues when a cascade is already in
/// flight. Handing this out as an `Option` reproduces both halves: the driver
/// passes it in, [`TickCtx::drain`] takes it for the duration of the drain, and
/// a nested `drain()` therefore finds `None` and only queues — which is the
/// count guard, not an approximation of it.
pub struct Drain<'a> {
    /// The driver's entry stack — vanilla's queue of pending notifications.
    pub pending: &'a mut Vec<UpdateEntry>,
    /// States met with no behaviour registered, for the unknown-block report.
    pub unknown_seen: &'a mut Vec<StateId>,
    /// Every delivered notification, when update recording is on.
    ///
    /// Lives here rather than on [`TickCtx`] because a drain is the only place
    /// updates are ever *delivered* — everywhere else they are merely queued.
    /// `None` when recording is off, which is the default: the tick loop should
    /// not pay for observability nobody asked for.
    pub upd_log: Option<&'a mut Vec<UpdateRecord>>,
    /// The phase currently executing, or `None` for a boundary dispatch.
    pub phase: Option<crate::phase::Phase>,
}

/// One delivered update — the raw material of a propagation view.
///
/// Recorded at the moment of *delivery* rather than of request, which is why it
/// can carry `state`: the block as it stood when the notification reached it.
/// Which block sits at a position mid-tick is what decides whether an update
/// does anything, and it is invisible in a per-tick snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateRecord {
    /// The tick this was delivered in.
    pub tick: u64,
    /// Position within the tick, counting from 0 — the scrubber's sub-tick axis.
    pub seq: u32,
    /// The block being notified.
    pub pos: Pos,
    /// The side the notification arrived from.
    pub from: Dir,
    /// `neighborChanged` or `updateShape`.
    pub kind: UpdateKind,
    /// The phase it landed in; `None` outside a phase walk.
    pub phase: Option<crate::phase::Phase>,
    /// The state at `pos` at dispatch time.
    pub state: StateId,
}

/// Everything a behaviour may read or change while it handles one tick,
/// update or event.
pub struct TickCtx<'a> {
    /// The driver's update pump, when this dispatch is allowed to run it.
    ///
    /// `None` inside a drain (so nested calls queue instead of recursing) and
    /// in unit tests that only want to observe what a behaviour queues.
    pub drain: Option<Drain<'a>>,
    /// Every registered behaviour: for dispatching `onPlace` on a state write,
    /// and for the update pump. Kept out of [`Drain`] so it stays reachable
    /// while a drain is in flight.
    pub behaviours: Option<&'a BehaviourTable>,
    /// Block storage.
    pub world: &'a mut World,
    /// Scheduled block ticks.
    pub ticks: &'a mut TickQueue,
    /// Scheduled **fluid** ticks — vanilla keeps these in a separate queue
    /// drained in their own phase, after block ticks.
    pub fluids: &'a mut TickQueue,
    /// Block events for this tick.
    pub events: &'a mut EventQueue,
    /// State descriptors, for behaviours that need to inspect a block by name.
    pub states: &'a StateRegistry,
    /// The tick currently being executed.
    pub tick: u64,
    /// Whether this dispatch is happening *between* ticks rather than inside one.
    ///
    /// Structure placement, block breaks and player clicks all happen in the
    /// server loop, outside `ServerLevel.tick` — at a moment when the game time
    /// still reads the last *completed* tick. A tick scheduled from there fires
    /// one tick sooner than the same schedule made inside a phase: captured with
    /// an observer, whose placement-provoked pulse lands on tick 1, not tick 2.
    /// [`TickCtx::schedule`] folds this in so behaviours never have to know when
    /// they are being called.
    pub boundary: bool,
    /// Deferred block writes, applied in the block-entities phase.
    ///
    /// Vanilla's moving pistons work this way: the block event replaces the moved
    /// blocks with `moving_piston` placeholders, and a block entity resolves them
    /// two ticks later. Modelling it as a deferred write puts the resolution in the
    /// same phase the game uses, so door timings come out right.
    pub moves: &'a mut Vec<PendingMove>,
    /// Block changes made this tick, when recording is on.
    ///
    /// Populated by [`TickCtx::set`] so a run can be compared against a trace
    /// captured from the real game. `None` when recording is off, which is the
    /// default — the tick loop should not pay for observability nobody asked for.
    pub log: Option<&'a mut Vec<BlockChange>>,
    /// Each comparator's last emitted output strength.
    ///
    /// Vanilla keeps this in a `ComparatorBlockEntity`, because the block *state*
    /// only carries `powered` and `mode` — it cannot express "I am on at strength
    /// 9". Comparator priming is exactly the consequence: a comparator schedules a
    /// tick when its output *strength* changes even though `powered` does not.
    pub comparator_out: &'a mut ComparatorOutputs,
    /// Container contents by position — vanilla's inventory block entities.
    ///
    /// What a comparator reads and a hopper moves. Kept with the simulation
    /// for the same reason as `comparator_out`: block states cannot express
    /// "27 slots holding 40 redstone". Mutate through
    /// [`TickCtx::set_inventory_slot`], which records the change and updates
    /// the comparators around the container.
    pub inventories: &'a mut crate::inventory::InventoryMap,
    /// Per-hopper cooldown and tick bookkeeping.
    pub hopper_state: &'a mut HopperMap,
    /// Pre-resolved command-block programs by position — set at build from
    /// each command block's `Command` NBT, immutable during a run.
    pub commands: &'a std::collections::HashMap<Pos, CommandProgram>,
    /// Command blocks' last-seen powered flags, for rising-edge detection.
    pub command_powered: &'a mut std::collections::HashMap<Pos, bool>,
    /// The block-entity tick list, reconciled on every block write: a hopper
    /// a command block setblocks into existence must tick, and one it
    /// removes must stop. Vanilla creates/destroys the block entity with the
    /// block; the engine keeps the tick list in step instead.
    pub tickers: &'a mut Vec<Pos>,
    /// The world's item entities — what hoppers vacuum and droppers eject.
    pub item_entities: &'a mut crate::entity::ItemEntities,
    /// The world's minecarts — for a hopper meeting a container cart
    /// (`HopperBlockEntity.getEntityContainer`) and a detector rail reading
    /// the cart parked on it.
    pub minecarts: &'a mut Vec<crate::minecart::MinecartState>,
    /// Conductor-per-state, for `updateNeighbourForOutputSignal`'s
    /// through-a-solid extension — a comparator reading a container through
    /// one conductor hears about the container's change via exactly this.
    pub conductors: &'a [bool],
    /// Container-slot changes made this tick, when recording is on.
    pub inv_log: Option<&'a mut Vec<InventoryChange>>,
    /// Recent redstone-torch toggles, for burnout detection.
    ///
    /// Burnout is the one behaviour that depends on *history* rather than on the
    /// current world, and behaviours are shared and immutable — so the record lives
    /// with the simulation and is reached through here.
    pub toggles: &'a mut Vec<(Pos, u64)>,
    /// Neighbour-update entries raised during this dispatch, in call order —
    /// vanilla's `addedThisLayer`. The driver moves them onto its stack after
    /// each single notification, which is what makes cascades depth-first in
    /// call order without any re-entrant dispatch.
    pub updates: &'a mut Vec<UpdateEntry>,
}

impl<'a> TickCtx<'a> {
    // Run one batch in-place until a handler pushes a nested batch. The
    // remaining directions must then resume *after* the nested work. A
    // callback may also grow the world, invalidating the cell strides.
    #[inline(always)]
    fn notify_batch<const SHAPE: bool>(
        &mut self,
        table: &BehaviourTable,
        origin: Pos,
        cursor: &mut u8,
        unknown_seen: &mut Vec<StateId>,
        except: Option<Dir>,
    ) -> Option<usize> {
        let (base, row, layer) = self.world.interior_neighbors_base(origin)?;
        Some(self.notify_batch_at::<SHAPE>(table, origin, base, row, layer, cursor, unknown_seen, except))
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn notify_batch_at<const SHAPE: bool>(
        &mut self,
        table: &BehaviourTable,
        origin: Pos,
        base: usize,
        row: isize,
        layer: isize,
        cursor: &mut u8,
        unknown_seen: &mut Vec<StateId>,
        except: Option<Dir>,
    ) -> usize {
        let start = *cursor;
        let mut omitted = 0;
        let bounds_gen = self.world.bounds_gen();
        let sim_bounded = self.world.sim_bounds().is_some();
        let hybrid_blocking = self.world.hybrid_blocking_compiled();
        let meta_ver = table.chunk_meta_version();
        let (steps, order) = if SHAPE {
            (
                [-1, 1, -row, row, -layer, layer],
                crate::pos::UPDATE_SHAPE_ORDER,
            )
        } else {
            (
                [-1, 1, -layer, layer, -row, row],
                crate::pos::UPDATE_ORDER,
            )
        };
        const SHAPE_OPP_CODES: [u8; 6] = [
            Dir::East as u8 + 1,
            Dir::West as u8 + 1,
            Dir::South as u8 + 1,
            Dir::North as u8 + 1,
            Dir::Up as u8 + 1,
            Dir::Down as u8 + 1,
        ];
        let act_slice = if SHAPE {
            table.shape_action_slice()
        } else {
            table.nb_action_slice()
        };
        let act_len = act_slice.len();
        let can_skip_settled =
            !SHAPE && self.item_entities.wire_orientation.is_none() && !crate::diagnostics::tracing();
        let i = *cursor as usize;
        if self.world.cell_active_slice(meta_ver).is_none() {
            return self.notify_batch_fallback::<SHAPE>(
                table,
                origin,
                base,
                row,
                layer,
                cursor,
                unknown_seen,
                except,
            );
        }
        let mut nwg = self.world.non_wire_gen();
        let bit_shift = if SHAPE { 1u32 } else { 0u32 };
        #[inline(always)]
        fn ca_mask6(ca: &[u64], base: usize, steps: [isize; 6], sh: u32) -> u8 {
            let lane = base & 31;
            let we = if lane != 0 && lane != 31 {
                let w = ca[base >> 5];
                (((w >> (((lane - 1) << 1) + sh as usize)) & 1) as u8)
                    | ((((w >> (((lane + 1) << 1) + sh as usize)) & 1) as u8) << 1)
            } else {
                let i0 = base.wrapping_add_signed(-1);
                let i1 = base.wrapping_add_signed(1);
                (((ca[i0 >> 5] >> (((i0 & 31) << 1) + sh as usize)) & 1) as u8)
                    | ((((ca[i1 >> 5] >> (((i1 & 31) << 1) + sh as usize)) & 1) as u8) << 1)
            };
            let i2 = base.wrapping_add_signed(steps[2]);
            let i3 = base.wrapping_add_signed(steps[3]);
            let i4 = base.wrapping_add_signed(steps[4]);
            let i5 = base.wrapping_add_signed(steps[5]);
            we | ((((ca[i2 >> 5] >> (((i2 & 31) << 1) + sh as usize)) & 1) as u8) << 2)
                | ((((ca[i3 >> 5] >> (((i3 & 31) << 1) + sh as usize)) & 1) as u8) << 3)
                | ((((ca[i4 >> 5] >> (((i4 & 31) << 1) + sh as usize)) & 1) as u8) << 4)
                | ((((ca[i5 >> 5] >> (((i5 & 31) << 1) + sh as usize)) & 1) as u8) << 5)
        }
        let mut active = {
            let ca = self.world.cell_active_slice(meta_ver).unwrap();
            let mut m = ca_mask6(ca, base, steps, bit_shift) & !((1u8 << i) - 1);
            if let Some(ex) = except {
                for (k, &dir) in order.iter().enumerate().skip(i) {
                    if dir == ex {
                        omitted = 1;
                        m &= !(1u8 << k);
                        break;
                    }
                }
            }
            m
        };
        while active != 0 {
            let mut found: Option<(usize, usize, StateId, u8)> = None;
            {
                let world = &*self.world;
                let states = world.raw_states();
                while active != 0 {
                    let hit_i = active.trailing_zeros() as usize;
                    active &= active - 1;
                    let target_idx = base.wrapping_add_signed(steps[hit_i]);
                    if can_skip_settled && world.is_wire_settled_or_piston_noop(target_idx) {
                        continue;
                    }
                    let state = states[target_idx];
                    let raw = state.raw() as usize;
                    let act = if raw < act_len {
                        act_slice[raw]
                    } else if SHAPE {
                        SHAPE_ACT_UNKNOWN
                    } else {
                        NB_ACT_UNKNOWN
                    };
                    if act == 0 {
                        continue;
                    }
                    if SHAPE {
                        if act <= 6 && act != SHAPE_OPP_CODES[hit_i] {
                            continue;
                        }
                        if act == SHAPE_ACT_UNKNOWN {
                            if state != StateId::AIR {
                                unknown_seen.push(state);
                            }
                            continue;
                        }
                    } else if act == NB_ACT_UNKNOWN {
                        if state != StateId::AIR {
                            unknown_seen.push(state);
                        }
                        continue;
                    }
                    found = Some((hit_i, target_idx, state, act));
                    break;
                }
            }
            let Some((hit_i, target_idx, state, act)) = found else {
                break;
            };
            let dir = order[hit_i];
            let target_pos = origin.offset(dir);
            if sim_bounded && !self.world.in_sim_bounds(target_pos) {
                continue;
            }
            if hybrid_blocking && self.world.is_compiled_owned_idx(target_idx) {
                self.world.record_hybrid_blocked(
                    target_pos,
                    dir.opposite(),
                    if SHAPE {
                        UpdateKind::Shape
                    } else {
                        UpdateKind::Neighbor
                    },
                );
                continue;
            }
            if SHAPE {
                if act <= 6 {
                    if crate::diagnostics::trace_sched_enabled() {
                        trace_sched_slow(
                            self.tick,
                            target_pos,
                            crate::observer::OBSERVER_PULSE_TICKS,
                            TickPriority::Normal,
                            self.boundary,
                        );
                    }
                    let delay = crate::observer::OBSERVER_PULSE_TICKS - u64::from(self.boundary);
                    self.ticks
                        .schedule(target_pos, self.tick, delay, TickPriority::Normal);
                    continue;
                }
                table.dispatch_shape(state, self, target_pos, dir.opposite());
            } else if act == NB_ACT_WATER {
                let delay = crate::fluid::WATER_TICK_DELAY - u64::from(self.boundary);
                self.fluids.schedule(
                    target_pos,
                    self.tick,
                    delay,
                    crate::schedule::TickPriority::Normal,
                );
                continue;
            } else {
                table.dispatch_neighbor_at(state, self, target_pos, dir.opposite(), target_idx);
            }
            if !self.updates.is_empty() || self.world.bounds_gen() != bounds_gen {
                *cursor = (hit_i + 1) as u8;
                return usize::from(*cursor - start) - omitted;
            }
            if self.world.non_wire_gen() != nwg {
                nwg = self.world.non_wire_gen();
                let next_i = hit_i + 1;
                if next_i >= 6 {
                    break;
                }
                let Some(ca) = self.world.cell_active_slice(meta_ver) else {
                    *cursor = next_i as u8;
                    return usize::from(next_i as u8 - start) - omitted;
                };
                let mut m = ca_mask6(ca, base, steps, bit_shift) & !((1u8 << next_i) - 1);
                if let Some(ex) = except {
                    for (k, &dir) in order.iter().enumerate().skip(next_i) {
                        if dir == ex {
                            m &= !(1u8 << k);
                            break;
                        }
                    }
                }
                active = m;
            }
        }
        *cursor = 6;
        usize::from(6 - start) - omitted
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn notify_batch_fallback<const SHAPE: bool>(
        &mut self,
        table: &BehaviourTable,
        origin: Pos,
        base: usize,
        row: isize,
        layer: isize,
        cursor: &mut u8,
        unknown_seen: &mut Vec<StateId>,
        except: Option<Dir>,
    ) -> usize {
        let start = *cursor;
        let mut omitted = 0;
        let bounds_gen = self.world.bounds_gen();
        let sim_bounded = self.world.sim_bounds().is_some();
        let hybrid_blocking = self.world.hybrid_blocking_compiled();
        let (steps, order) = if SHAPE {
            (
                [-1, 1, -row, row, -layer, layer],
                crate::pos::UPDATE_SHAPE_ORDER,
            )
        } else {
            (
                [-1, 1, -layer, layer, -row, row],
                crate::pos::UPDATE_ORDER,
            )
        };
        const SHAPE_OPP_CODES: [u8; 6] = [
            Dir::East as u8 + 1,
            Dir::West as u8 + 1,
            Dir::South as u8 + 1,
            Dir::North as u8 + 1,
            Dir::Up as u8 + 1,
            Dir::Down as u8 + 1,
        ];
        let act_slice = if SHAPE {
            table.shape_action_slice()
        } else {
            table.nb_action_slice()
        };
        let act_len = act_slice.len();
        let can_skip_settled =
            !SHAPE && self.item_entities.wire_orientation.is_none() && !crate::diagnostics::tracing();
        let mut i = *cursor as usize;
        while i < 6 {
            let mut found: Option<(usize, usize, StateId, u8)> = None;
            {
                let states = self.world.raw_states();
                while i < 6 {
                    if except == Some(order[i]) {
                        omitted = 1;
                        i += 1;
                        continue;
                    }
                    let target_idx = base.wrapping_add_signed(steps[i]);
                    let state = states[target_idx];
                    let raw = state.raw() as usize;
                    let act = if raw < act_len {
                        act_slice[raw]
                    } else if SHAPE {
                        SHAPE_ACT_UNKNOWN
                    } else {
                        NB_ACT_UNKNOWN
                    };
                    if act == 0 {
                        i += 1;
                        continue;
                    }
                    if SHAPE {
                        if act <= 6 && act != SHAPE_OPP_CODES[i] {
                            i += 1;
                            continue;
                        }
                        if act == SHAPE_ACT_UNKNOWN {
                            if state != StateId::AIR {
                                unknown_seen.push(state);
                            }
                            i += 1;
                            continue;
                        }
                    } else {
                        if act == NB_ACT_UNKNOWN {
                            if state != StateId::AIR {
                                unknown_seen.push(state);
                            }
                            i += 1;
                            continue;
                        }
                        if can_skip_settled {
                            if act == NB_ACT_WIRE && self.world.is_wire_settled(target_idx) {
                                i += 1;
                                continue;
                            }
                            if act == NB_ACT_PISTON && self.world.is_piston_noop(target_idx) {
                                i += 1;
                                continue;
                            }
                        }
                    }
                    found = Some((i, target_idx, state, act));
                    break;
                }
            }
            let Some((hit_i, target_idx, state, act)) = found else {
                break;
            };
            i = hit_i + 1;
            let dir = order[hit_i];
            let target_pos = origin.offset(dir);
            if sim_bounded && !self.world.in_sim_bounds(target_pos) {
                continue;
            }
            if hybrid_blocking && self.world.is_compiled_owned_idx(target_idx) {
                self.world.record_hybrid_blocked(
                    target_pos,
                    dir.opposite(),
                    if SHAPE {
                        UpdateKind::Shape
                    } else {
                        UpdateKind::Neighbor
                    },
                );
                continue;
            }
            if SHAPE {
                if act <= 6 {
                    if crate::diagnostics::trace_sched_enabled() {
                        trace_sched_slow(
                            self.tick,
                            target_pos,
                            crate::observer::OBSERVER_PULSE_TICKS,
                            TickPriority::Normal,
                            self.boundary,
                        );
                    }
                    let delay = crate::observer::OBSERVER_PULSE_TICKS - u64::from(self.boundary);
                    self.ticks
                        .schedule(target_pos, self.tick, delay, TickPriority::Normal);
                    continue;
                }
                table.dispatch_shape(state, self, target_pos, dir.opposite());
            } else {
                if act == NB_ACT_WATER {
                    let delay = crate::fluid::WATER_TICK_DELAY - u64::from(self.boundary);
                    self.fluids.schedule(
                        target_pos,
                        self.tick,
                        delay,
                        crate::schedule::TickPriority::Normal,
                    );
                    continue;
                }
                table.dispatch_neighbor_at(state, self, target_pos, dir.opposite(), target_idx);
            }
            if !self.updates.is_empty() || self.world.bounds_gen() != bounds_gen {
                *cursor = i as u8;
                return usize::from(*cursor - start) - omitted;
            }
        }
        *cursor = 6;
        usize::from(*cursor - start) - omitted
    }

    /// Fused interior fast path for a 7-center vanilla wire neighbor wave:
    /// validates `local_reader(pos)` (margin >= 2 in all 3 axes) ONCE, then
    /// reads the 25-cell L1-radius-2 `cell_active` diamond from the L1-resident
    /// `wire_diamond_memo` (1 L1 load on hits across resumes and multi-step
    /// falling edges; 13 `cell_active` loads on miss) and expands it to 7×6-bit
    /// center masks in pure ALU ops.
    ///
    /// Outlined (`#[inline(never)]`) to keep `TickCtx::drain` compact and keep
    /// hot loop pointers in registers without stack spilling.
    #[inline(never)]
    fn notify_wire_neighbors(
        &mut self,
        table: &BehaviourTable,
        pos: Pos,
        packed: &mut u32,
        unknown_seen: &mut Vec<StateId>,
    ) -> Option<usize> {
        let reader = self.world.local_reader(pos)?;
        let base0 = reader.base;
        let row = reader.row;
        let layer = reader.layer;
        let order = *packed & 0x001F_FFFF;
        let mut c = ((*packed >> 21) & 7) as usize;
        let mut i = ((*packed >> 24) & 7) as usize;
        if c >= 7 {
            return Some(0);
        }
        let meta_ver = table.chunk_meta_version();
        if self.world.cell_active_slice(meta_ver).is_none() {
            return Some(self.notify_wire_neighbors_fallback(
                table,
                pos,
                base0,
                row,
                layer,
                packed,
                unknown_seen,
            ));
        }

        #[inline(always)]
        fn ca_bit(ca: &[u64], idx: usize) -> u32 {
            ((ca[idx >> 5] >> ((idx & 31) << 1)) & 1) as u32
        }

        #[inline(always)]
        fn ca_trio(ca: &[u64], center: usize) -> (u32, u32, u32) {
            let lane = center & 31;
            if lane != 0 && lane != 31 {
                let w = (ca[center >> 5] >> ((lane - 1) << 1)) as u32;
                (w & 1, (w >> 2) & 1, (w >> 4) & 1)
            } else {
                (
                    ca_bit(ca, center.wrapping_add_signed(-1)),
                    ca_bit(ca, center),
                    ca_bit(ca, center.wrapping_add_signed(1)),
                )
            }
        }

        #[inline(always)]
        fn ca_five(ca: &[u64], center: usize) -> (u32, u32, u32, u32, u32) {
            let lane = center & 31;
            if (2..=29).contains(&lane) {
                let w = (ca[center >> 5] >> ((lane - 2) << 1)) as u32;
                (
                    w & 1,
                    (w >> 2) & 1,
                    (w >> 4) & 1,
                    (w >> 6) & 1,
                    (w >> 8) & 1,
                )
            } else {
                (
                    ca_bit(ca, center.wrapping_add_signed(-2)),
                    ca_bit(ca, center.wrapping_add_signed(-1)),
                    ca_bit(ca, center),
                    ca_bit(ca, center.wrapping_add_signed(1)),
                    ca_bit(ca, center.wrapping_add_signed(2)),
                )
            }
        }

        #[inline(always)]
        fn ca_diamond25(ca: &[u64], base0: usize, row: isize, layer: isize) -> u32 {
            let (w2, w1, c0, e1, e2) = ca_five(ca, base0);
            let bd = base0.wrapping_add_signed(-layer);
            let bu = base0.wrapping_add_signed(layer);
            let bn = base0.wrapping_add_signed(-row);
            let bs = base0.wrapping_add_signed(row);
            let (d_w, d_c, d_e) = ca_trio(ca, bd);
            let (u_w, u_c, u_e) = ca_trio(ca, bu);
            let (n_w, n_c, n_e) = ca_trio(ca, bn);
            let (s_w, s_c, s_e) = ca_trio(ca, bs);
            let d2 = ca_bit(ca, bd.wrapping_add_signed(-layer));
            let u2 = ca_bit(ca, bu.wrapping_add_signed(layer));
            let n2 = ca_bit(ca, bn.wrapping_add_signed(-row));
            let s2 = ca_bit(ca, bs.wrapping_add_signed(row));
            let dn = ca_bit(ca, bd.wrapping_add_signed(-row));
            let ds = ca_bit(ca, bd.wrapping_add_signed(row));
            let un = ca_bit(ca, bu.wrapping_add_signed(-row));
            let us = ca_bit(ca, bu.wrapping_add_signed(row));
            c0 | (w1 << 1)
                | (e1 << 2)
                | (d_c << 3)
                | (u_c << 4)
                | (n_c << 5)
                | (s_c << 6)
                | (w2 << 7)
                | (e2 << 8)
                | (d2 << 9)
                | (u2 << 10)
                | (n2 << 11)
                | (s2 << 12)
                | (d_w << 13)
                | (d_e << 14)
                | (u_w << 15)
                | (u_e << 16)
                | (n_w << 17)
                | (n_e << 18)
                | (s_w << 19)
                | (s_e << 20)
                | (dn << 21)
                | (ds << 22)
                | (un << 23)
                | (us << 24)
        }

        #[inline(always)]
        fn expand_diamond25(d: u32) -> u64 {
            let b = |k: u32| u64::from((d >> k) & 1);
            let c0 = b(0);
            let w1 = b(1);
            let e1 = b(2);
            let d_c = b(3);
            let u_c = b(4);
            let n_c = b(5);
            let s_c = b(6);
            let w2 = b(7);
            let e2 = b(8);
            let d2 = b(9);
            let u2 = b(10);
            let n2 = b(11);
            let s2 = b(12);
            let d_w = b(13);
            let d_e = b(14);
            let u_w = b(15);
            let u_e = b(16);
            let n_w = b(17);
            let n_e = b(18);
            let s_w = b(19);
            let s_e = b(20);
            let dn = b(21);
            let ds = b(22);
            let un = b(23);
            let us = b(24);
            let m0 = w1 | (e1 << 1) | (d_c << 2) | (u_c << 3) | (n_c << 4) | (s_c << 5);
            let m1 = d_w | (d_e << 1) | (d2 << 2) | (c0 << 3) | (dn << 4) | (ds << 5);
            let m2 = u_w | (u_e << 1) | (c0 << 2) | (u2 << 3) | (un << 4) | (us << 5);
            let m3 = n_w | (n_e << 1) | (dn << 2) | (un << 3) | (n2 << 4) | (c0 << 5);
            let m4 = s_w | (s_e << 1) | (ds << 2) | (us << 3) | (c0 << 4) | (s2 << 5);
            let m5 = w2 | (c0 << 1) | (d_w << 2) | (u_w << 3) | (n_w << 4) | (s_w << 5);
            let m6 = c0 | (e2 << 1) | (d_e << 2) | (u_e << 3) | (n_e << 4) | (s_e << 5);
            m0 | (m1 << 6)
                | (m2 << 12)
                | (m3 << 18)
                | (m4 << 24)
                | (m5 << 30)
                | (m6 << 36)
        }

        let start_total = c * 6 + i;
        let bounds_gen = self.world.bounds_gen();
        let sim_bounded = self.world.sim_bounds().is_some();
        let hybrid_blocking = self.world.hybrid_blocking_compiled();
        let can_skip_settled =
            self.item_entities.wire_orientation.is_none() && !crate::diagnostics::tracing();
        let nb_action = table.nb_action_slice();
        let act_len = nb_action.len();
        let center_steps: [isize; 7] = [0, -layer, layer, -row, row, -1, 1];
        const OPP_SELF_DIR: [usize; 7] = [usize::MAX, 3, 2, 5, 4, 1, 0];
        let nb_steps: [isize; 6] = [-1, 1, -layer, layer, -row, row];

        let mut cag = self.world.cell_active_gen();
        let d25 = if let Some(cached) = self.world.wire_diamond_get(base0) {
            cached
        } else {
            let Some(ca) = self.world.cell_active_slice(meta_ver) else {
                return Some(0);
            };
            let d = ca_diamond25(ca, base0, row, layer);
            self.world.wire_diamond_put(base0, d);
            d
        };
        let mut sg = self.world.state_gen();
        let mut self_settled = can_skip_settled && self.world.is_wire_settled(base0);
        // Fast exit: no active listener anywhere in the 24 surrounding cells.
        if (d25 & !1u32) == 0 && self_settled {
            *packed = order | (7u32 << 21);
            return Some(42 - start_total);
        }
        let mut m42 = expand_diamond25(d25);

        while c < 7 {
            let code = ((order >> (c * 3)) & 7) as usize;
            let mut active = (((m42 >> (code * 6)) & 0x3F) as u8) & !((1u8 << i) - 1);
            let opp_self = OPP_SELF_DIR[code];
            if opp_self < 6 && self_settled {
                active &= !(1u8 << opp_self);
            }
            if active != 0 {
                let cbase = base0.wrapping_add_signed(center_steps[code]);
                while active != 0 {
                    let mut found: Option<(usize, usize, StateId, u8)> = None;
                    {
                        let world = &*self.world;
                        let states = world.raw_states();
                        while active != 0 {
                            let hit_i = active.trailing_zeros() as usize;
                            active &= active - 1;
                            let target_idx = cbase.wrapping_add_signed(nb_steps[hit_i]);
                            if can_skip_settled && world.is_wire_settled_or_piston_noop(target_idx)
                            {
                                continue;
                            }
                            let state = states[target_idx];
                            let raw = state.raw() as usize;
                            let act = if raw < act_len {
                                nb_action[raw]
                            } else {
                                NB_ACT_UNKNOWN
                            };
                            if act == NB_ACT_SKIP {
                                continue;
                            }
                            if act == NB_ACT_UNKNOWN {
                                if state != StateId::AIR {
                                    unknown_seen.push(state);
                                }
                                continue;
                            }
                            found = Some((hit_i, target_idx, state, act));
                            break;
                        }
                    }
                    let Some((hit_i, target_idx, state, act)) = found else {
                        break;
                    };
                    let origin = wire_center_pos(pos, code);
                    let dir = crate::pos::UPDATE_ORDER[hit_i];
                    let target_pos = origin.offset(dir);
                    if sim_bounded && !self.world.in_sim_bounds(target_pos) {
                        continue;
                    }
                    if hybrid_blocking && self.world.is_compiled_owned_idx(target_idx) {
                        self.world.record_hybrid_blocked(
                            target_pos,
                            dir.opposite(),
                            UpdateKind::Neighbor,
                        );
                        continue;
                    }
                    if act == NB_ACT_WATER {
                        let delay = crate::fluid::WATER_TICK_DELAY - u64::from(self.boundary);
                        self.fluids.schedule(
                            target_pos,
                            self.tick,
                            delay,
                            crate::schedule::TickPriority::Normal,
                        );
                        continue;
                    }
                    table.dispatch_neighbor_at(state, self, target_pos, dir.opposite(), target_idx);
                    if !self.updates.is_empty() || self.world.bounds_gen() != bounds_gen {
                        let mut ni = hit_i + 1;
                        let mut nc = c;
                        if ni >= 6 {
                            nc += 1;
                            ni = 0;
                        }
                        *packed = order | ((nc as u32) << 21) | ((ni as u32) << 24);
                        return Some((nc * 6 + ni) - start_total);
                    }
                    if can_skip_settled && self.world.state_gen() != sg {
                        sg = self.world.state_gen();
                        self_settled = self.world.is_wire_settled(base0);
                    }
                    if self.world.cell_active_gen() != cag {
                        cag = self.world.cell_active_gen();
                        let Some(ca) = self.world.cell_active_slice(meta_ver) else {
                            let next_i = hit_i + 1;
                            let (nc, ni) = if next_i >= 6 { (c + 1, 0) } else { (c, next_i) };
                            *packed = order | ((nc as u32) << 21) | ((ni as u32) << 24);
                            return Some((nc * 6 + ni) - start_total);
                        };
                        let d = ca_diamond25(ca, base0, row, layer);
                        self.world.wire_diamond_put(base0, d);
                        m42 = expand_diamond25(d);
                        let next_i = hit_i + 1;
                        if next_i >= 6 {
                            break;
                        }
                        active =
                            (((m42 >> (code * 6)) & 0x3F) as u8) & !((1u8 << next_i) - 1);
                        if opp_self < 6 && self_settled {
                            active &= !(1u8 << opp_self);
                        }
                    }
                }
            }
            c += 1;
            i = 0;
        }
        *packed = order | (7u32 << 21);
        Some(42 - start_total)
    }

    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn notify_wire_neighbors_fallback(
        &mut self,
        table: &BehaviourTable,
        pos: Pos,
        base0: usize,
        row: isize,
        layer: isize,
        packed: &mut u32,
        unknown_seen: &mut Vec<StateId>,
    ) -> usize {
        let order = *packed & 0x001F_FFFF;
        let mut c = ((*packed >> 21) & 7) as usize;
        let mut i = ((*packed >> 24) & 7) as usize;
        let start_total = c * 6 + i;
        let bounds_gen = self.world.bounds_gen();
        let sim_bounded = self.world.sim_bounds().is_some();
        let hybrid_blocking = self.world.hybrid_blocking_compiled();
        let can_skip_settled =
            self.item_entities.wire_orientation.is_none() && !crate::diagnostics::tracing();
        let nb_action = table.nb_action_slice();
        let act_len = nb_action.len();
        let center_steps: [isize; 7] = [0, -layer, layer, -row, row, -1, 1];
        const OPP_SELF_DIR: [usize; 7] = [usize::MAX, 3, 2, 5, 4, 1, 0];
        let nb_steps: [isize; 6] = [-1, 1, -layer, layer, -row, row];

        while c < 7 {
            let code = ((order >> (c * 3)) & 7) as usize;
            let cbase = base0.wrapping_add_signed(center_steps[code]);
            let opp_self = OPP_SELF_DIR[code];
            while i < 6 {
                let mut found: Option<(usize, usize, StateId, u8)> = None;
                {
                    let states = self.world.raw_states();
                    let self_settled = can_skip_settled && self.world.is_wire_settled(base0);
                    while i < 6 {
                        if i == opp_self && self_settled {
                            i += 1;
                            continue;
                        }
                        let target_idx = cbase.wrapping_add_signed(nb_steps[i]);
                        let state = states[target_idx];
                        let raw = state.raw() as usize;
                        let act = if raw < act_len {
                            nb_action[raw]
                        } else {
                            NB_ACT_UNKNOWN
                        };
                        if act == NB_ACT_SKIP {
                            i += 1;
                            continue;
                        }
                        if act == NB_ACT_UNKNOWN {
                            if state != StateId::AIR {
                                unknown_seen.push(state);
                            }
                            i += 1;
                            continue;
                        }
                        if can_skip_settled {
                            if act == NB_ACT_WIRE && self.world.is_wire_settled(target_idx) {
                                i += 1;
                                continue;
                            }
                            if act == NB_ACT_PISTON && self.world.is_piston_noop(target_idx) {
                                i += 1;
                                continue;
                            }
                        }
                        found = Some((i, target_idx, state, act));
                        break;
                    }
                }
                let Some((hit_i, target_idx, state, act)) = found else {
                    break;
                };
                i = hit_i + 1;
                let origin = wire_center_pos(pos, code);
                let dir = crate::pos::UPDATE_ORDER[hit_i];
                let target_pos = origin.offset(dir);
                if sim_bounded && !self.world.in_sim_bounds(target_pos) {
                    continue;
                }
                if hybrid_blocking && self.world.is_compiled_owned_idx(target_idx) {
                    self.world.record_hybrid_blocked(
                        target_pos,
                        dir.opposite(),
                        UpdateKind::Neighbor,
                    );
                    continue;
                }
                if act == NB_ACT_WATER {
                    let delay = crate::fluid::WATER_TICK_DELAY - u64::from(self.boundary);
                    self.fluids.schedule(
                        target_pos,
                        self.tick,
                        delay,
                        crate::schedule::TickPriority::Normal,
                    );
                    continue;
                }
                table.dispatch_neighbor_at(state, self, target_pos, dir.opposite(), target_idx);
                if !self.updates.is_empty() || self.world.bounds_gen() != bounds_gen {
                    if i >= 6 {
                        c += 1;
                        i = 0;
                    }
                    *packed = order | ((c as u32) << 21) | ((i as u32) << 24);
                    return (c * 6 + i) - start_total;
                }
            }
            c += 1;
            i = 0;
        }
        *packed = order | (7u32 << 21);
        42 - start_total
    }

    /// Direct stack-based `update_neighbors_at(pos) + drain()` fast path when
    /// interior flat `base` is already known.
    #[inline]
    pub(crate) fn update_neighbors_and_drain_at(&mut self, pos: Pos, base: usize) {
        let row = self.world.size_x() as isize;
        let layer = self.world.layer_stride() as isize;
        if self.try_direct_batch_at::<false>(pos, base, row, layer) {
            return;
        }
        self.update_neighbors_at(pos);
        self.drain();
    }

    /// Direct stack-based `update_neighbour_shapes(pos) + drain()` fast path when
    /// interior flat `base` is already known.
    #[inline]
    pub(crate) fn update_neighbour_shapes_and_drain_at(&mut self, pos: Pos, base: usize) {
        let row = self.world.size_x() as isize;
        let layer = self.world.layer_stride() as isize;
        if self.try_direct_batch_at::<true>(pos, base, row, layer) {
            return;
        }
        self.update_neighbour_shapes(pos);
        self.drain();
    }

    /// Direct stack-based `update_neighbors_at(pos) + drain()` fast path: avoids
    /// pushing/popping `self.updates` and `pump.pending` when no nested updates
    /// are raised during the 6-neighbour pass.
    #[inline]
    pub(crate) fn update_neighbors_and_drain(&mut self, pos: Pos) {
        if self.try_direct_batch::<false>(pos) {
            return;
        }
        self.update_neighbors_at(pos);
        self.drain();
    }

    /// Direct stack-based `update_neighbour_shapes(pos) + drain()` fast path.
    #[inline]
    pub(crate) fn update_neighbour_shapes_and_drain(&mut self, pos: Pos) {
        if self.try_direct_batch::<true>(pos) {
            return;
        }
        self.update_neighbour_shapes(pos);
        self.drain();
    }

    /// Fused `neighbors_at + neighbor_shapes` direct fast path when `previous`
    /// and `state` have no indirect shape targets: loads the 6 neighbour states
    /// and flags ONCE; if all 6 neighbours are inert/no-neighbor/plain-water
    /// (zero world mutations during the neighbor pass) AND all 6 neighbours
    /// either skip shape updates or are vanilla observers, runs both passes
    /// inline in ~10 ns without a second lookup or `self.updates` round-trip.
    #[inline]
    pub(crate) fn try_direct_set_notify(&mut self, pos: Pos) -> bool {
        let Some((base, row, layer)) = self.world.interior_neighbors_base(pos) else {
            return false;
        };
        self.try_direct_set_notify_at(pos, base, row, layer)
    }

    #[inline]
    pub(crate) fn try_direct_set_notify_at(
        &mut self,
        pos: Pos,
        base: usize,
        row: isize,
        layer: isize,
    ) -> bool {
        if !self.updates.is_empty()
            || crate::diagnostics::trace_updates_enabled()
            || crate::diagnostics::trace_notify_enabled()
            || self.world.sim_bounds().is_some()
            || self.world.hybrid_blocking_compiled()
        {
            return false;
        }
        let Some(table) = self.behaviours else {
            return false;
        };
        // Comparators hear of these two cells away.
        if table.has_analog_output(self.world.raw_states()[base]) {
            return false;
        }
        let Some(pump) = self.drain.take() else {
            return false;
        };
        if !pump.pending.is_empty() || pump.upd_log.is_some() {
            self.drain = Some(pump);
            return false;
        }
        let meta_ver = table.chunk_meta_version();
        if let Some(ca) = self.world.cell_active_slice(meta_ver) {
            #[inline(always)]
            fn bits2(ca: &[u64], idx: usize) -> u64 {
                (ca[idx >> 5] >> ((idx & 31) << 1)) & 3
            }
            let lane = base & 31;
            let we = if lane != 0 && lane != 31 {
                let w = ca[base >> 5];
                ((w >> ((lane - 1) << 1)) | (w >> ((lane + 1) << 1))) & 3
            } else {
                bits2(ca, base.wrapping_add_signed(-1)) | bits2(ca, base.wrapping_add_signed(1))
            };
            let or6 = we
                | bits2(ca, base.wrapping_add_signed(-layer))
                | bits2(ca, base.wrapping_add_signed(layer))
                | bits2(ca, base.wrapping_add_signed(-row))
                | bits2(ca, base.wrapping_add_signed(row));
            if or6 == 0 {
                self.drain = Some(pump);
                return true;
            }
        } else {
            let air_inert = table.flags_of(StateId::AIR) & FLAG_INERT != 0;
            if air_inert
                && !table.has_custom
                && (self.world.orth_listener_bits_interior(meta_ver, pos)
                    & (CHUNK_HAS_NB_LISTENER | CHUNK_HAS_SHAPE_LISTENER))
                    == 0
            {
                self.drain = Some(pump);
                return true;
            }
        }
        let states = self.world.raw_states();
        let nb_action = table.nb_action_slice();
        let shape_action = table.shape_action_slice();
        let nlen = nb_action.len();
        #[inline(always)]
        fn load_u8(slice: &[u8], len: usize, s: StateId, fallback: u8) -> u8 {
            let r = s.raw() as usize;
            if r < len { slice[r] } else { fallback }
        }
        // UPDATE_ORDER: [West, East, Down, Up, North, South]
        let s0 = states[base.wrapping_add_signed(-1)];
        let s1 = states[base.wrapping_add_signed(1)];
        let s2 = states[base.wrapping_add_signed(-layer)];
        let s3 = states[base.wrapping_add_signed(layer)];
        let s4 = states[base.wrapping_add_signed(-row)];
        let s5 = states[base.wrapping_add_signed(row)];
        let na0 = load_u8(nb_action, nlen, s0, NB_ACT_UNKNOWN);
        let na1 = load_u8(nb_action, nlen, s1, NB_ACT_UNKNOWN);
        let na2 = load_u8(nb_action, nlen, s2, NB_ACT_UNKNOWN);
        let na3 = load_u8(nb_action, nlen, s3, NB_ACT_UNKNOWN);
        let na4 = load_u8(nb_action, nlen, s4, NB_ACT_UNKNOWN);
        let na5 = load_u8(nb_action, nlen, s5, NB_ACT_UNKNOWN);
        let na_or = na0 | na1 | na2 | na3 | na4 | na5;
        if na_or <= NB_ACT_WATER {
            let sa0 = load_u8(shape_action, nlen, s0, SHAPE_ACT_UNKNOWN);
            let sa1 = load_u8(shape_action, nlen, s1, SHAPE_ACT_UNKNOWN);
            let sa2 = load_u8(shape_action, nlen, s2, SHAPE_ACT_UNKNOWN);
            let sa3 = load_u8(shape_action, nlen, s3, SHAPE_ACT_UNKNOWN);
            let sa4 = load_u8(shape_action, nlen, s4, SHAPE_ACT_UNKNOWN);
            let sa5 = load_u8(shape_action, nlen, s5, SHAPE_ACT_UNKNOWN);
            let sa_or = sa0 | sa1 | sa2 | sa3 | sa4 | sa5;
            if (na_or | sa_or) == 0 {
                self.drain = Some(pump);
                return true;
            }
            if (sa_or & SHAPE_ACT_OTHER) == 0 {
                let tick = self.tick;
                if na_or != 0 {
                    let delay = crate::fluid::WATER_TICK_DELAY - u64::from(self.boundary);
                    if na0 == NB_ACT_WATER {
                        self.fluids.schedule(pos.offset(Dir::West), tick, delay, crate::schedule::TickPriority::Normal);
                    }
                    if na1 == NB_ACT_WATER {
                        self.fluids.schedule(pos.offset(Dir::East), tick, delay, crate::schedule::TickPriority::Normal);
                    }
                    if na2 == NB_ACT_WATER {
                        self.fluids.schedule(pos.offset(Dir::Down), tick, delay, crate::schedule::TickPriority::Normal);
                    }
                    if na3 == NB_ACT_WATER {
                        self.fluids.schedule(pos.offset(Dir::Up), tick, delay, crate::schedule::TickPriority::Normal);
                    }
                    if na4 == NB_ACT_WATER {
                        self.fluids.schedule(pos.offset(Dir::North), tick, delay, crate::schedule::TickPriority::Normal);
                    }
                    if na5 == NB_ACT_WATER {
                        self.fluids.schedule(pos.offset(Dir::South), tick, delay, crate::schedule::TickPriority::Normal);
                    }
                }
                if sa_or != 0 {
                    // UPDATE_SHAPE_ORDER = [West(0), East(1), North(4), South(5), Down(2), Up(3)]
                    let obs_delay = crate::observer::OBSERVER_PULSE_TICKS - u64::from(self.boundary);
                    let trace_sched = crate::diagnostics::trace_sched_enabled();
                    let obs_slots: [(u8, Dir, u8); 6] = [
                        (sa0, Dir::West, Dir::East as u8 + 1),
                        (sa1, Dir::East, Dir::West as u8 + 1),
                        (sa4, Dir::North, Dir::South as u8 + 1),
                        (sa5, Dir::South, Dir::North as u8 + 1),
                        (sa2, Dir::Down, Dir::Up as u8 + 1),
                        (sa3, Dir::Up, Dir::Down as u8 + 1),
                    ];
                    for (w, dir, opp_code) in obs_slots {
                        if w == opp_code {
                            let target_pos = pos.offset(dir);
                            if trace_sched {
                                trace_sched_slow(
                                    tick,
                                    target_pos,
                                    crate::observer::OBSERVER_PULSE_TICKS,
                                    TickPriority::Normal,
                                    self.boundary,
                                );
                            }
                            self.ticks
                                .schedule(target_pos, tick, obs_delay, TickPriority::Normal);
                        }
                    }
                }
                self.drain = Some(pump);
                return true;
            }
        }
        self.drain = Some(pump);
        false
    }

    #[inline]
    fn try_direct_batch<const SHAPE: bool>(&mut self, pos: Pos) -> bool {
        let Some((base, row, layer)) = self.world.interior_neighbors_base(pos) else {
            return false;
        };
        self.try_direct_batch_at::<SHAPE>(pos, base, row, layer)
    }

    #[inline]
    fn try_direct_batch_at<const SHAPE: bool>(
        &mut self,
        pos: Pos,
        base: usize,
        row: isize,
        layer: isize,
    ) -> bool {
        if !self.updates.is_empty()
            || crate::diagnostics::trace_updates_enabled()
            || crate::diagnostics::trace_notify_enabled()
        {
            return false;
        }
        let Some(table) = self.behaviours else {
            return false;
        };
        let Some(pump_ref) = self.drain.as_ref() else {
            return false;
        };
        if !pump_ref.pending.is_empty() || pump_ref.upd_log.is_some() {
            return false;
        }
        // Ultra-fast zero-active exit: ~90% of piston-moved blocks (slime, honey,
        // concrete, terracotta, glass) have zero active neighbors in `cell_active`.
        // Checking `cell_active` directly here avoids `self.drain.take()`,
        // `notify_batch_at` setup, and returns in 5 L2 loads + 0 calls.
        let meta_ver = table.chunk_meta_version();
        if let Some(ca) = self.world.cell_active_slice(meta_ver) {
            let sh = if SHAPE { 1usize } else { 0usize };
            #[inline(always)]
            fn bit1(ca: &[u64], idx: usize, sh: usize) -> u64 {
                (ca[idx >> 5] >> (((idx & 31) << 1) + sh)) & 1
            }
            let lane = base & 31;
            let we = if lane != 0 && lane != 31 {
                let w = ca[base >> 5];
                ((w >> (((lane - 1) << 1) + sh)) | (w >> (((lane + 1) << 1) + sh))) & 1
            } else {
                bit1(ca, base.wrapping_add_signed(-1), sh)
                    | bit1(ca, base.wrapping_add_signed(1), sh)
            };
            let any = we
                | bit1(ca, base.wrapping_add_signed(-layer), sh)
                | bit1(ca, base.wrapping_add_signed(layer), sh)
                | bit1(ca, base.wrapping_add_signed(-row), sh)
                | bit1(ca, base.wrapping_add_signed(row), sh);
            if any == 0 {
                return true;
            }
        }
        self.try_direct_batch_at_active::<SHAPE>(table, pos, base, row, layer)
    }

    #[inline(never)]
    fn try_direct_batch_at_active<const SHAPE: bool>(
        &mut self,
        table: &BehaviourTable,
        pos: Pos,
        base: usize,
        row: isize,
        layer: isize,
    ) -> bool {
        let Some(pump) = self.drain.take() else {
            return false;
        };
        let mut cursor = 0u8;
        let _ = self.notify_batch_at::<SHAPE>(
            table,
            pos,
            base,
            row,
            layer,
            &mut cursor,
            pump.unknown_seen,
            None,
        );
        if cursor == 6 && self.updates.is_empty() {
            self.drain = Some(pump);
            return true;
        }
        if cursor < 6 {
            let entry = if SHAPE {
                UpdateEntry {
                    repr: UpdateEntryRepr::NeighborShapes { pos, cursor },
                }
            } else {
                UpdateEntry {
                    repr: UpdateEntryRepr::NeighborsAt { pos, cursor },
                }
            };
            pump.pending.push(entry);
        }
        self.drain = Some(pump);
        self.drain();
        true
    }

    /// Deliver every queued update now, exactly as [`Simulation::propagate`]
    /// does — because it *is* that loop, reached from inside a handler.
    ///
    /// `moveBlocks` needs this: it notifies the positions its push emptied
    /// while it is still running, before `triggerEvent` writes the piston base
    /// as extended. Queueing those and letting the driver drain them afterwards
    /// shows the notified blocks a piston that has already finished moving.
    ///
    /// Re-entrant calls are no-ops that leave the entries queued, which is what
    /// vanilla's `count` guard does inside `CollectingNeighborUpdater`.
    pub fn drain(&mut self) {
        // Vanilla's `maxChainedNeighborUpdates`: a circuit that keeps
        // re-notifying itself reports rather than hangs.
        const MAX_UPDATE_CASCADE: usize = 1_000_000;
        let Some(mut pump) = self.drain.take() else {
            return;
        };
        let Some(table) = self.behaviours else {
            self.drain = Some(pump);
            return;
        };
        let trace_notify = crate::diagnostics::trace_notify_enabled();
        let fast_path = pump.upd_log.is_none() && !trace_notify;
        let air_inert = table.flags_of(StateId::AIR) & FLAG_INERT != 0;
        let mut delivered = 0usize;
        loop {
            // addedThisLayer joins the stack reversed, so the first-queued
            // entry ends on top and runs first.
            while let Some(entry) = self.updates.pop() {
                pump.pending.push(entry);
            }
            // Near the cascade limit and at world borders, fall through to
            // the one-at-a-time path with exact accounting and air semantics.
            if fast_path && delivered <= MAX_UPDATE_CASCADE - 6 {
                let Some(top) = pump.pending.last_mut() else {
                    break;
                };
                match &mut top.repr {
                    UpdateEntryRepr::WireNeighbors { pos, packed }
                        if delivered <= MAX_UPDATE_CASCADE - 42 =>
                    {
                        if let Some(n) =
                            self.notify_wire_neighbors(table, *pos, packed, pump.unknown_seen)
                        {
                            delivered += n;
                            if ((*packed >> 21) & 7) >= 7 {
                                pump.pending.pop();
                            }
                            continue;
                        }
                    }
                    UpdateEntryRepr::NeighborsAt { pos, cursor } => {
                        if let Some(n) =
                            self.notify_batch::<false>(table, *pos, cursor, pump.unknown_seen, None)
                        {
                            delivered += n;
                            if *cursor == 6 {
                                pump.pending.pop();
                            }
                            continue;
                        }
                    }
                    UpdateEntryRepr::NeighborsExcept { pos, skip, cursor } => {
                        if let Some(n) = self.notify_batch::<false>(
                            table,
                            *pos,
                            cursor,
                            pump.unknown_seen,
                            Some(*skip),
                        ) {
                            delivered += n;
                            if *cursor == 6 {
                                pump.pending.pop();
                            }
                            continue;
                        }
                    }
                    UpdateEntryRepr::NeighborShapes { pos, cursor } => {
                        if let Some(n) =
                            self.notify_batch::<true>(table, *pos, cursor, pump.unknown_seen, None)
                        {
                            delivered += n;
                            if *cursor == 6 {
                                pump.pending.pop();
                            }
                            continue;
                        }
                    }
                    UpdateEntryRepr::OwnShapes { pos, cursor } => {
                        let target = *pos;
                        if !self.world.in_sim_bounds(target) {
                            pump.pending.pop();
                            continue;
                        }
                        let mut dispatched: Option<(StateId, Dir)> = None;
                        while (*cursor as usize) < 6 {
                            let dir = crate::pos::UPDATE_SHAPE_ORDER[*cursor as usize];
                            *cursor += 1;
                            delivered += 1;
                            let state = self.world.get(target);
                            if air_inert && state == StateId::AIR {
                                continue;
                            }
                            let flags = table.flags_of(state);
                            if flags & (FLAG_INERT | FLAG_NO_SHAPE_UPDATE) != 0 {
                                continue;
                            }
                            if flags == 0 {
                                if state != StateId::AIR {
                                    pump.unknown_seen.push(state);
                                }
                                continue;
                            }
                            dispatched = Some((state, dir));
                            break;
                        }
                        if let Some((state, from)) = dispatched {
                            if self.world.hybrid_blocking_compiled()
                                && self.world.is_compiled_owned(target)
                            {
                                self.world.record_hybrid_blocked(target, from, UpdateKind::Shape);
                            } else {
                                table.dispatch_active(state, self, target, from, UpdateKind::Shape);
                            }
                        } else {
                            pump.pending.pop();
                        }
                        continue;
                    }
                    UpdateEntryRepr::Single { item, done } => {
                        if *done {
                            pump.pending.pop();
                            continue;
                        }
                        let (pos, from, kind) = *item;
                        pump.pending.pop();
                        delivered += 1;
                        if !self.world.in_sim_bounds(pos) {
                            continue;
                        }
                        let state = self.world.get(pos);
                        if air_inert && state == StateId::AIR {
                            continue;
                        }
                        let flags = table.flags_of(state);
                        if flags == 0 {
                            if state != StateId::AIR {
                                pump.unknown_seen.push(state);
                            }
                            continue;
                        }
                        if self.world.hybrid_blocking_compiled() && self.world.is_compiled_owned(pos)
                        {
                            self.world.record_hybrid_blocked(pos, from, kind);
                            continue;
                        }
                        match kind {
                            UpdateKind::Neighbor => {
                                if flags & (FLAG_INERT | FLAG_NO_NEIGHBOR) == 0 {
                                    table.dispatch_neighbor(state, self, pos, from);
                                }
                            }
                            UpdateKind::Shape => {
                                if flags & (FLAG_INERT | FLAG_NO_SHAPE_UPDATE) == 0 {
                                    table.dispatch_shape(state, self, pos, from);
                                }
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            let Some(top) = pump.pending.last_mut() else {
                break;
            };
            let Some((pos, from, kind)) = top.next() else {
                pump.pending.pop();
                continue;
            };
            delivered += 1;
            if delivered > MAX_UPDATE_CASCADE {
                self.updates.clear();
                pump.pending.clear();
                break;
            }
            if !self.world.in_sim_bounds(pos) {
                continue;
            }
            let state = self.world.get(pos);
            // Recorded before the behaviour lookup, so a notification landing on
            // air or on an unregistered block still shows up: the question a
            // propagation view answers is "what did the update reach", not
            // "what reacted to it".
            if let Some(log) = pump.upd_log.as_deref_mut() {
                let tick = self.tick;
                let seq = match log.last() {
                    Some(last) if last.tick == tick => last.seq + 1,
                    _ => 0,
                };
                log.push(UpdateRecord {
                    tick,
                    seq,
                    pos,
                    from,
                    kind,
                    phase: pump.phase,
                    state,
                });
            }
            if trace_notify {
                trace_notify_slow(self.tick, pos, kind, from, state, self.states);
            }
            if self.world.hybrid_blocking_compiled() && self.world.is_compiled_owned(pos) {
                self.world.record_hybrid_blocked(pos, from, kind);
                continue;
            }
            if !table.dispatch_update(state, self, pos, from, kind) && state != StateId::AIR {
                pump.unknown_seen.push(state);
            }
        }
        self.drain = Some(pump);
    }

    /// Schedule a block tick at `pos`.
    ///
    /// From a boundary dispatch the effective "now" is the last completed tick —
    /// `self.tick` here is the tick the change will be *observed* in, which is one
    /// later. See [`TickCtx::boundary`].
    pub fn schedule(&mut self, pos: Pos, delay: u64, priority: TickPriority) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        // `MC_TICK_TRACE_SCHED=x,y,z[;...]` — who books a tick, and in what
        // order. Two blocks scheduled for the same tick fire in insertion
        // order, so this is what decides races between them.
        if crate::diagnostics::trace_sched_enabled() {
            trace_sched_slow(self.tick, pos, delay, priority, self.boundary);
        }
        // Folded into the delay rather than the tick so that a boundary schedule
        // before tick 0 still lands on tick `delay - 1` instead of underflowing.
        // A boundary delay of 0 stays 0: it would fire in the upcoming tick's
        // block-ticks phase either way.
        let delay = if self.boundary {
            delay.saturating_sub(1)
        } else {
            delay
        };
        self.ticks.schedule(pos, self.tick, delay, priority);
    }

    /// Schedule a fluid tick at `pos`, with the same boundary folding as
    /// [`TickCtx::schedule`].
    pub fn schedule_fluid(&mut self, pos: Pos, delay: u64) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        let delay = if self.boundary {
            delay.saturating_sub(1)
        } else {
            delay
        };
        self.fluids
            .schedule(pos, self.tick, delay, TickPriority::Normal);
    }

    /// Queue a block event for this tick's block-events phase.
    pub fn queue_event(&mut self, pos: Pos, id: u8, param: u8) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        let block = self.world.get(pos);
        if crate::diagnostics::trace_events_enabled() {
            trace_event_queue_slow(self.tick, pos, id, block, self.states);
        }
        self.events.push(BlockEvent {
            pos,
            id,
            param,
            block,
        });
    }

    /// The state at `pos`.
    pub fn get(&self, pos: Pos) -> StateId {
        self.world.get(pos)
    }

    /// `markAndNotifyBlock`'s indirect passes: the old state's, then — after the
    /// six-neighbour shape pass — the new state's. Both, because a connection
    /// that has just gone away still has to tell what it was reaching.
    fn indirect_shapes(&mut self, pos: Pos, state: StateId) {
        let Some(table) = self.behaviours else { return };
        if !table.has_indirect_shapes(state) {
            return;
        }
        match table.entries.get(state.raw() as usize).and_then(Option::as_ref) {
            Some(RegisteredBehaviour::VanillaWire(wire)) => {
                wire.enqueue_indirect_shapes(self, pos);
            }
            Some(entry) => {
                let targets = entry.as_behaviour().indirect_shape_targets(self.world, pos);
                for (target, from) in targets {
                    trace_update("shape", target);
                    self.enqueue_one(target, from, UpdateKind::Shape);
                }
            }
            None => {}
        }
    }

    #[inline]
    pub(crate) fn is_recording_updates(&self) -> bool {
        self.world.recording_updates || self.drain.as_ref().is_some_and(|d| d.upd_log.is_some())
    }

    #[inline]
    pub(crate) fn enqueue_shape_one(&mut self, pos: Pos, from: Dir) {
        self.enqueue_one(pos, from, UpdateKind::Shape);
    }

    /// Queue one `updateNeighborsAt(pos)` entry.
    pub fn update_neighbors_at(&mut self, pos: Pos) {
        self.updates.push(UpdateEntry::neighbors_at(pos));
    }

    /// Queue one `updateNeighbourShapes(pos)` entry.
    ///
    /// Normally a consequence of a write's flags, but `moveBlocks` calls it
    /// directly: the slots a push vacates are cleared with flag 82, which
    /// carries `UPDATE_KNOWN_SHAPE` and so says nothing, and the shape pass is
    /// then run over them by hand.
    pub fn update_neighbour_shapes(&mut self, pos: Pos) {
        self.updates.push(UpdateEntry::neighbor_shapes(pos));
    }

    /// `updateNeighborsAtExceptFromFacing`: the same entry minus one side.
    pub fn update_neighbors_except(&mut self, pos: Pos, skip: Dir) {
        self.updates.push(UpdateEntry::neighbors_except(pos, skip));
    }

    /// Fast `update_neighbors_except` that skips queueing when all 5 non-skipped
    /// neighbors of interior `pos` are inert (`cell_active` bit 0 == 0) and
    /// update recording is off.
    #[inline]
    pub(crate) fn update_neighbors_except_skip_inert(&mut self, pos: Pos, skip: Dir) {
        if !self.is_recording_updates() {
            if let Some(table) = self.behaviours {
                let meta_ver = table.chunk_meta_version();
                if let Some(reader) = self.world.local_reader(pos) {
                    if let Some(ca) = self.world.cell_active_slice(meta_ver) {
                        let base = reader.base;
                        let row = reader.row;
                        let layer = reader.layer;
                        let dirs: [(Dir, isize); 6] = [
                            (Dir::West, -1),
                            (Dir::East, 1),
                            (Dir::Down, -layer),
                            (Dir::Up, layer),
                            (Dir::North, -row),
                            (Dir::South, row),
                        ];
                        let mut any = false;
                        for &(d, step) in &dirs {
                            if d == skip {
                                continue;
                            }
                            let idx = base.wrapping_add_signed(step);
                            if ((ca[idx >> 5] >> ((idx & 31) << 1)) & 1) != 0 {
                                any = true;
                                break;
                            }
                        }
                        if !any {
                            return;
                        }
                    }
                }
            }
        }
        self.updates.push(UpdateEntry::neighbors_except(pos, skip));
    }

    /// `updateFromNeighbourShapes(pos)`.
    pub fn update_self_shapes(&mut self, pos: Pos) {
        self.updates.push(UpdateEntry::own_shapes(pos));
    }

    /// The pitch of a sound: one `nextFloat` of the level random.
    pub(crate) fn draw_sound_pitch(&mut self) {
        if let Some(rng) = self.item_entities.rng.as_mut() {
            rng.skip_float();
        }
    }

    /// `Block.popResource`: throw `item` out of the middle of `pos`, returning
    /// the entity. Without a seeded random, at the mean of the scatter.
    ///
    /// The level random places the item. How it is thrown comes out of the new
    /// entity's own random, which no seed reaches, so that is always the mean.
    pub(crate) fn pop_item(&mut self, pos: Pos, item: &str) -> u32 {
        let offset = match self.item_entities.rng.as_mut() {
            Some(rng) => [
                rng.next_double_between(-0.25, 0.25),
                rng.next_double_between(-0.25, 0.25) - 0.125,
                rng.next_double_between(-0.25, 0.25),
            ],
            None => [0.0, -0.125, 0.0],
        };
        let at = [
            f64::from(pos.x) + 0.5 + offset[0],
            f64::from(pos.y) + 0.5 + offset[1],
            f64::from(pos.z) + 0.5 + offset[2],
        ];
        self.item_entities
            .spawn((item.to_string(), 1), at, crate::entity::MEAN_ITEM_THROW, 10)
    }

    /// What is left of `pos` without its block: a source if it was waterlogged.
    pub(crate) fn state_without_block(&self, pos: Pos) -> StateId {
        let wet = self
            .states
            .descriptor(self.world.get(pos))
            .is_some_and(|d| crate::state::prop(d, "waterlogged") == Some("true"));
        let water = wet.then(|| self.states.get("minecraft:water[level=0]")).flatten();
        water.unwrap_or(StateId::AIR)
    }

    /// `Level.destroyBlock` with drops, for a block that lost its support.
    pub(crate) fn drop_unsupported(&mut self, pos: Pos) {
        let Some(descriptor) = self.states.descriptor(self.world.get(pos)) else {
            return;
        };
        let item = crate::state::block_name(descriptor).to_string();
        let left = self.state_without_block(pos);
        self.pop_item(pos, &item);
        self.set(pos, left);
        self.vibrate(pos, crate::sculk::DESTROYED);
    }

    /// Queue a single notification (`level.neighborChanged` directly).
    pub fn notify(&mut self, pos: Pos, from: Dir) {
        trace_update("neighbor", pos);
        self.enqueue_one(pos, from, UpdateKind::Neighbor);
    }

    fn enqueue_one(&mut self, pos: Pos, from: Dir, kind: UpdateKind) {
        self.updates.push(UpdateEntry::single(pos, from, kind));
    }

    /// Set the state at `pos` and notify its six neighbours.
    ///
    /// Notifications are queued as one `updateNeighborsAt` entry; see
    /// [`TickCtx::updates`]. Nothing is queued if the write changed nothing,
    /// which is what stops two blocks that keep re-asserting the same state
    /// from looping forever.
    pub fn set(&mut self, pos: Pos, state: StateId) {
        self.set_inner(pos, state, true);
    }

    /// Flag-3 write that skips `on_state_changed` on the newly written state
    /// (used by same-block powered flips like `PoweredRail` where `on_state_changed`
    /// is only for external placement and would otherwise redundantly re-walk the
    /// entire 16-rail chain on every single flip).
    pub(crate) fn set_skip_on_state_changed(&mut self, pos: Pos, state: StateId) {
        self.set_inner(pos, state, false);
    }

    #[inline(always)]
    fn set_inner(&mut self, pos: Pos, state: StateId, run_on_state_changed: bool) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        trace_write("set(flag3)", pos, self.states, state);
        let Some((previous, base, interior)) = self.world.swap_with_index(pos, state) else {
            return;
        };
        let bounds_gen = self.world.bounds_gen();
        if let Some(log) = self.log.as_deref_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }
        self.reconcile_ticker(pos, previous, state);
        // `LevelChunk.setBlockState`: `onRemove` runs first, and only when
        // the block *identity* changed — a wire flipping power stays a wire
        // and hears nothing.
        if let Some(table) = self.behaviours {
            if table.has_on_removed(previous)
                && self.states.block_of_opt(previous) != self.states.block_of_opt(state)
            {
                if let Some(behaviour) = table.get(previous) {
                    behaviour.on_removed(self, pos);
                }
            }
            // `LevelChunk.setBlockState` runs `onPlace` before `markAndNotifyBlock`
            // reaches the neighbours at all.
            if run_on_state_changed && table.has_on_state_changed(state) {
                if let Some(behaviour) = table.get(state) {
                    behaviour.on_state_changed(self, pos);
                }
            }
        }
        let no_indirect = self.behaviours.is_some_and(|t| {
            !t.has_indirect_shapes(previous) && !t.has_indirect_shapes(state)
        });
        if no_indirect {
            let direct_ok = if interior && self.world.bounds_gen() == bounds_gen {
                let row = self.world.size_x() as isize;
                let layer = self.world.layer_stride() as isize;
                self.try_direct_set_notify_at(pos, base, row, layer)
            } else {
                self.try_direct_set_notify(pos)
            };
            if direct_ok {
                return;
            }
        }
        self.update_neighbors_and_drain(pos);
        self.poke_analog_output(pos, state);
        self.indirect_shapes(pos, previous);
        self.update_neighbour_shapes(pos);
        self.indirect_shapes(pos, state);
    }

    /// Set a block without notifying anything, for loading a structure.
    ///
    /// Unlike [`TickCtx::set_quiet`], this writes straight to the world and
    /// records nothing, so it must not be used while a timeline is
    /// recording — see the invariant on
    /// [`crate::sim::Simulation::record_timeline`].
    pub fn set_silent(&mut self, pos: Pos, state: StateId) {
        self.world.set(pos, state);
    }

    /// Finish a moving piston: derive the landed state, run its placement hook,
    /// then notify neighbors and finally the landed block itself. In particular,
    /// a landed piston queues its power check before waking the piston below it.
    pub(crate) fn land_moved_block(&mut self, pos: Pos, state: StateId) {
        self.set_quiet(pos, state);
        let observing = self.drain.as_ref().is_some_and(|d| d.upd_log.is_some())
            || crate::diagnostics::trace_updates_enabled()
            || crate::diagnostics::trace_notify_enabled();
        let initial_flags = self.behaviours.map_or(0, |t| t.flags_of(state));
        let skip_own_shapes = !observing
            && (initial_flags & (FLAG_INERT | FLAG_NO_SHAPE_UPDATE) != 0);
        if !skip_own_shapes {
            self.update_self_shapes(pos);
            self.drain();
        }
        let state = if skip_own_shapes { state } else { self.world.get(pos) };
        let post_flags = self.behaviours.map_or(0, |t| t.flags_of(state));
        if post_flags & FLAG_INERT == 0 {
            if let Some(behaviour) = self.behaviours.and_then(|table| table.get(state)) {
                behaviour.on_placed(self, pos);
                self.drain();
            }
        }
        let gen_after_placed = self.world.state_gen();
        let moves_after_placed = self.moves.len();
        if self.world.get(pos) == state && !self.try_direct_set_notify(pos) {
            self.update_neighbors_and_drain(pos);
            self.poke_analog_output(pos, state);
            self.update_neighbour_shapes_and_drain(pos);
        }
        let final_state = self.world.get(pos);
        let final_flags = self.behaviours.map_or(0, |t| t.flags_of(final_state));
        // A landed piston just ran `on_placed` (`checkIfExtend`). If the
        // neighbor/shape passes mutated nothing in `world` or `moves`, the
        // trailing self-`neighborChanged` sees identical state and is a no-op.
        let skip_dup_piston = !observing
            && final_state == state
            && (final_flags & FLAG_VANILLA_PISTON != 0)
            && self.world.state_gen() == gen_after_placed
            && self.moves.len() == moves_after_placed;
        if !skip_dup_piston && (observing || (final_flags & (FLAG_INERT | FLAG_NO_NEIGHBOR) == 0)) {
            self.notify(pos, Dir::Down);
            self.drain();
        }
    }

    /// Set the state at `pos`, recording it, without notifying its neighbours.
    ///
    /// Vanilla's piston moves write their placeholders and vacated slots with
    /// update flags that suppress neighbour block updates (`324`, `82`, `68`) —
    /// which is why a piston does not react to its own move until the blocks
    /// land. The write is still real and a snapshot capture sees it, so it is
    /// logged; only the notifications are withheld.
    pub fn set_quiet(&mut self, pos: Pos, state: StateId) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        trace_write("set_quiet", pos, self.states, state);
        let Some(previous) = self.world.swap(pos, state) else {
            return;
        };
        if let Some(log) = self.log.as_deref_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }
        self.reconcile_ticker(pos, previous, state);
    }

    /// A **flag 2** write: no neighbour updates, but the shape pass still
    /// runs (`markAndNotifyBlock` only skips it for `UPDATE_KNOWN_SHAPE`).
    /// This is the dust evaluator's write — and it is how an observer
    /// watching redstone dust sees a power change at all.
    pub fn set_shape_only(&mut self, pos: Pos, state: StateId) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        trace_write("set_shape_only", pos, self.states, state);
        let Some(previous) = self.world.swap(pos, state) else {
            return;
        };
        if let Some(log) = self.log.as_deref_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }
        self.reconcile_ticker(pos, previous, state);
        self.indirect_shapes(pos, previous);
        self.update_neighbour_shapes(pos);
        self.indirect_shapes(pos, state);
    }

    /// Fast flag-2 write for a wire power-only change when the interior flat
    /// index `(base, row, layer)` is already known, under the same terms as
    /// [`Self::set_wire_power_only`].
    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub(crate) fn set_wire_power_only_at(
        &mut self,
        pos: Pos,
        base: usize,
        row: isize,
        layer: isize,
        state: StateId,
        power_crossed: bool,
        known_no_shape_watcher: bool,
    ) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        let recording_updates = self
            .drain
            .as_ref()
            .is_some_and(|d| d.upd_log.is_some())
            || crate::diagnostics::trace_updates_enabled()
            || crate::diagnostics::trace_notify_enabled();
        if recording_updates {
            self.set_shape_only(pos, state);
            return;
        }
        trace_write("set_shape_only", pos, self.states, state);
        let Some(previous) = self
            .world
            .swap_wire_power_at_known(base, pos, state, power_crossed)
        else {
            return;
        };
        if let Some(log) = self.log.as_deref_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }
        if known_no_shape_watcher {
            return;
        }
        if let Some(table) = self.behaviours {
            let needs_shape = if !table.has_custom
                && (self
                    .world
                    .orth_listener_bits_interior(table.chunk_meta_version(), pos)
                    & CHUNK_HAS_WIRE_SHAPE_WATCHER)
                    == 0
            {
                false
            } else {
                let states = self.world.raw_states();
                let flags_slice = table.flags_slice();
                let steps = [-1, 1, -row, row, -layer, layer];
                steps.into_iter().any(|step| {
                    let s = states[base.wrapping_add_signed(step)];
                    s != StateId::AIR
                        && (flags_slice.get(s.raw() as usize).copied().unwrap_or(0)
                            & FLAG_SHAPE_WATCHES_WIRE_POWER
                            != 0)
                })
            };
            if needs_shape {
                self.update_neighbour_shapes(pos);
            }
        } else {
            self.indirect_shapes(pos, previous);
            self.update_neighbour_shapes(pos);
            self.indirect_shapes(pos, state);
        }
    }

    /// Fast flag-2 write specifically for a wire power-only change (same wire
    /// connection shape) that turns no dust ([`crate::wire::WireWorld::turns_dust`]).
    /// When update recording/tracing is off and none of the
    /// six orthogonal neighbours have a shape handler that can observe a wire's
    /// power property (e.g. observer, leaves, waterlogged wall/fence, falling
    /// block, or custom behaviour), all shape notifications and diagonal
    /// `indirect_shapes` passes are provably no-ops and can be skipped.
    #[inline]
    pub(crate) fn set_wire_power_only(&mut self, pos: Pos, state: StateId) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        let recording_updates = self
            .drain
            .as_ref()
            .is_some_and(|d| d.upd_log.is_some())
            || crate::diagnostics::trace_updates_enabled()
            || crate::diagnostics::trace_notify_enabled();
        if recording_updates {
            self.set_shape_only(pos, state);
            return;
        }
        trace_write("set_shape_only", pos, self.states, state);
        let Some(previous) = self.world.swap_wire_power(pos, state) else {
            return;
        };
        if let Some(log) = self.log.as_deref_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }
        self.reconcile_ticker(pos, previous, state);
        if let Some(table) = self.behaviours {
            // Check whether any of the 6 orthogonal neighbours can react to a
            // wire power-only shape change. Diagonal indirect_shapes only ever
            // targets other wires, and the caller has ruled those out.
            let needs_shape = if let Some((base, row, layer)) = self.world.interior_neighbors_base(pos) {
                let states = self.world.raw_states();
                let steps = [-1, 1, -row, row, -layer, layer];
                steps.into_iter().any(|step| {
                    let s = states[base.wrapping_add_signed(step)];
                    s != StateId::AIR && (table.flags_of(s) & FLAG_SHAPE_WATCHES_WIRE_POWER != 0)
                })
            } else {
                crate::pos::UPDATE_SHAPE_ORDER.into_iter().any(|dir| {
                    let s = self.world.get(pos.offset(dir));
                    s != StateId::AIR && (table.flags_of(s) & FLAG_SHAPE_WATCHES_WIRE_POWER != 0)
                })
            };
            if needs_shape {
                self.update_neighbour_shapes(pos);
            }
        } else {
            self.indirect_shapes(pos, previous);
            self.update_neighbour_shapes(pos);
            self.indirect_shapes(pos, state);
        }
    }

    /// Piston movement write at a known strictly-interior flat `base` index
    /// (zero `world.index()` and zero `interior_neighbors_base()` recomputation).
    #[inline]
    pub(crate) fn set_piston_moved_at<const SHAPES: bool>(
        &mut self,
        pos: Pos,
        base: usize,
        state: StateId,
    ) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        trace_write("set_quiet", pos, self.states, state);
        let Some(previous) = self.world.swap_at_known(base, pos, state) else {
            return;
        };
        let bounds_gen = self.world.bounds_gen();
        if let Some(log) = self.log.as_deref_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }
        // Single flags check: 95%+ of piston-moved cells (air, slime, honey,
        // concrete, terracotta, glass, moving_piston) are FLAG_INERT and have
        // no block-entity ticker, no `on_removed`, and no `indirect_shapes`.
        let both_inert = self.behaviours.is_some_and(|t| {
            (t.flags_of(previous) & t.flags_of(state) & FLAG_INERT) != 0
        });
        if !both_inert {
            self.reconcile_ticker(pos, previous, state);
            if let Some(table) = self.behaviours {
                if table.has_on_removed(previous) && !self.states.same_block(previous, state) {
                    if let Some(behaviour) = table.get(previous) {
                        behaviour.on_removed(self, pos);
                        self.drain();
                    }
                }
            }
        }
        if SHAPES {
            let no_indirect = both_inert
                || self.behaviours.is_some_and(|t| {
                    !t.has_indirect_shapes(previous) && !t.has_indirect_shapes(state)
                });
            if no_indirect {
                let direct_ok = if self.world.bounds_gen() == bounds_gen {
                    let row = self.world.size_x() as isize;
                    let layer = self.world.layer_stride() as isize;
                    self.try_direct_batch_at::<true>(pos, base, row, layer)
                } else {
                    self.try_direct_batch::<true>(pos)
                };
                if direct_ok {
                    return;
                }
            }
            self.indirect_shapes(pos, previous);
            self.update_neighbour_shapes(pos);
            self.indirect_shapes(pos, state);
        }
    }

    /// Piston movement writes (flags 82/324). `UPDATE_MOVE_BY_PISTON` still
    /// invokes the removed block's callback even without ordinary neighbor
    /// updates. A moved, pulsing observer must withdraw its output here.
    pub(crate) fn set_piston_moved(&mut self, pos: Pos, state: StateId, shapes: bool) {
        if !self.world.in_sim_bounds(pos) {
            return;
        }
        trace_write("set_quiet", pos, self.states, state);
        let Some((previous, base, interior)) = self.world.swap_with_index(pos, state) else {
            return;
        };
        let bounds_gen = self.world.bounds_gen();
        if let Some(log) = self.log.as_deref_mut() {
            log.push(BlockChange {
                tick: self.tick,
                pos,
                from: previous,
                to: state,
            });
        }
        self.reconcile_ticker(pos, previous, state);
        if let Some(table) = self.behaviours {
            if table.has_on_removed(previous) && !self.states.same_block(previous, state) {
                if let Some(behaviour) = table.get(previous) {
                    behaviour.on_removed(self, pos);
                    self.drain();
                }
            }
        }
        if shapes {
            let no_indirect = self.behaviours.is_some_and(|t| {
                !t.has_indirect_shapes(previous) && !t.has_indirect_shapes(state)
            });
            if no_indirect {
                let direct_ok = if interior && self.world.bounds_gen() == bounds_gen {
                    let row = self.world.size_x() as isize;
                    let layer = self.world.layer_stride() as isize;
                    self.try_direct_batch_at::<true>(pos, base, row, layer)
                } else {
                    self.try_direct_batch::<true>(pos)
                };
                if direct_ok {
                    return;
                }
            }
            self.indirect_shapes(pos, previous);
            self.update_neighbour_shapes(pos);
            self.indirect_shapes(pos, state);
        }
    }

    /// Keep the block-entity tick list in step with a write — see
    /// [`TickCtx::tickers`]. Appended in write order, which is vanilla's
    /// creation order for freshly made block entities.
    #[inline]
    fn reconcile_ticker(&mut self, pos: Pos, previous: StateId, state: StateId) {
        let Some(table) = self.behaviours else { return };
        if !table.has_any_tickers() {
            return;
        }
        let was = table.is_ticker(previous);
        let is = table.is_ticker(state);
        if is && !was {
            if !self.tickers.contains(&pos) {
                self.tickers.push(pos);
            }
        } else if was && !is {
            self.tickers.retain(|p| *p != pos);
        }
    }

    /// Have the block entity at `pos` tick, after those that already do.
    pub(crate) fn start_ticker(&mut self, pos: Pos) {
        if !self.tickers.contains(&pos) {
            self.tickers.push(pos);
        }
    }

    /// The output strength a comparator at `pos` last emitted.
    pub fn stored_comparator_output(&self, pos: Pos) -> u8 {
        self.comparator_out.get(&pos).copied().unwrap_or(0)
    }

    /// Remember the output strength a comparator at `pos` is now emitting.
    pub fn store_comparator_output(&mut self, pos: Pos, strength: u8) {
        self.comparator_out.insert(pos, strength);
        self.world.mark_dirty_comparator(pos);
        self.world.record_hybrid_comparator(pos);
        self.world.bump_gen();
    }

    /// Record that a torch at `pos` toggled on this tick.
    pub fn record_toggle(&mut self, pos: Pos) {
        self.toggles.push((pos, self.tick));
    }

    /// How many times a torch at `pos` toggled within the last `window` ticks.
    /// One exactly `window` ticks old still counts: the game drops entries with
    /// `now - when > 60`.
    pub fn recent_toggles(&self, pos: Pos, window: u64) -> usize {
        self.toggles
            .iter()
            .filter(|(p, t)| *p == pos && self.tick.saturating_sub(*t) <= window)
            .count()
    }

    /// The `(item id, count)` in a container slot, `None` when empty.
    pub fn inventory_slot(&self, pos: Pos, slot: u8) -> Option<(String, u8)> {
        self.inventories.get(&pos).and_then(|inv| {
            inv.stacks
                .iter()
                .find(|stack| stack.slot == slot && stack.count > 0)
                .map(|stack| (stack.id.clone(), stack.count))
        })
    }

    /// Detach and return the container contents carried by the stack in a
    /// slot — a shulker box's slots travelling with the item.
    pub fn take_slot_contents(
        &mut self,
        pos: Pos,
        slot: u8,
    ) -> Option<Vec<crate::inventory::ItemStack>> {
        self.inventories.get_mut(&pos).and_then(|inv| {
            inv.stacks
                .iter_mut()
                .find(|stack| stack.slot == slot)
                .and_then(|stack| stack.contents.take())
        })
    }

    /// Attach container contents to the stack in a slot. No-op when empty —
    /// contents only ever ride on a real item.
    pub fn set_slot_contents(
        &mut self,
        pos: Pos,
        slot: u8,
        contents: Option<Vec<crate::inventory::ItemStack>>,
    ) {
        let Some(contents) = contents else { return };
        if let Some(inv) = self.inventories.get_mut(&pos) {
            if let Some(stack) = inv.stacks.iter_mut().find(|stack| stack.slot == slot) {
                stack.contents = Some(contents);
            }
        }
    }

    /// `HopperBlockEntity.getEntityContainer`: the container cart whose box
    /// intersects the 1-cube centred at `center`. Vanilla picks one at random
    /// and draws for it even when there is only one, so each look counts in a
    /// seeded run. Without a seed it is the cart with the lowest id.
    pub fn cart_container_at(&mut self, center: [f64; 3]) -> Option<usize> {
        let mut found: smallvec::SmallVec<[usize; 4]> = smallvec::SmallVec::new();
        for (index, cart) in self.minecarts.iter().enumerate() {
            if cart.removed || cart.inventory.is_none() {
                continue;
            }
            let (emin, emax) = crate::minecart::cart_aabb(cart.pos);
            let hit = (0..3)
                .all(|axis| emin[axis] < center[axis] + 0.5 && emax[axis] > center[axis] - 0.5);
            if hit {
                found.push(index);
            }
        }
        found.sort_unstable_by_key(|&index| self.minecarts[index].id);
        let pick = match self.item_entities.rng.as_mut() {
            Some(rng) if !found.is_empty() => rng.next_int(found.len() as i32) as usize,
            _ => 0,
        };
        found.get(pick).copied()
    }

    /// Read a container cart's slot, hopper-style: `(id, count)` or `None`.
    pub fn cart_slot(&self, cart: usize, slot: u8) -> Option<(String, u8)> {
        self.minecarts[cart].inventory.as_ref().and_then(|inv| {
            inv.stacks
                .iter()
                .find(|stack| stack.slot == slot && stack.count > 0)
                .map(|stack| (stack.id.clone(), stack.count))
        })
    }

    /// Write a container cart's slot, recording the change (keyed at the
    /// cart's block cell) and poking `updateNeighbourForOutputSignal` there —
    /// how a comparator behind the detector rail under the cart notices.
    pub fn set_cart_slot(&mut self, cart: usize, slot: u8, to: Option<(String, u8)>) {
        let from = self.cart_slot(cart, slot);
        if from == to {
            return;
        }
        let cell = {
            let pos = self.minecarts[cart].pos;
            Pos::new(
                pos[0].floor() as i32,
                pos[1].floor() as i32,
                pos[2].floor() as i32,
            )
        };
        let inv = self.minecarts[cart]
            .inventory
            .as_mut()
            .expect("set_cart_slot on a cart with no container");
        inv.stacks.retain(|stack| stack.slot != slot);
        if let Some((id, count)) = &to {
            let stack = crate::inventory::ItemStack {
                slot,
                id: id.clone(),
                count: *count,
                contents: None,
            };
            let at = inv.stacks.iter().position(|s| s.slot > slot).unwrap_or(inv.stacks.len());
            inv.stacks.insert(at, stack);
        }
        self.world.bump_inv_gen();
        if let Some(log) = self.inv_log.as_deref_mut() {
            log.push(InventoryChange {
                tick: self.tick,
                pos: cell,
                slot,
                from,
                to,
            });
        }
        // The same `Plane.HORIZONTAL` sweep as [`TickCtx::set_inventory_slot`].
        for dir in [Dir::North, Dir::East, Dir::South, Dir::West] {
            let neighbor = cell.offset(dir);
            self.notify(neighbor, dir.opposite());
            let state = self.world.get(neighbor);
            if self
                .conductors
                .get(state.raw() as usize)
                .copied()
                .unwrap_or(false)
            {
                self.notify(neighbor.offset(dir), dir.opposite());
            }
        }
    }

    /// Detach and return container contents riding a cart's slot — the cart
    /// half of [`TickCtx::take_slot_contents`].
    pub fn take_cart_slot_contents(
        &mut self,
        cart: usize,
        slot: u8,
    ) -> Option<Vec<crate::inventory::ItemStack>> {
        self.minecarts[cart].inventory.as_mut().and_then(|inv| {
            inv.stacks
                .iter_mut()
                .find(|stack| stack.slot == slot)
                .and_then(|stack| stack.contents.take())
        })
    }

    /// Attach container contents to a cart's slot — the cart half of
    /// [`TickCtx::set_slot_contents`].
    pub fn set_cart_slot_contents(
        &mut self,
        cart: usize,
        slot: u8,
        contents: Option<Vec<crate::inventory::ItemStack>>,
    ) {
        let Some(contents) = contents else { return };
        if let Some(inv) = self.minecarts[cart].inventory.as_mut() {
            if let Some(stack) = inv.stacks.iter_mut().find(|stack| stack.slot == slot) {
                stack.contents = Some(contents);
            }
        }
    }

    /// Write a container slot, recording the change and updating comparators.
    ///
    /// The comparator update mirrors `Level.updateNeighbourForOutputSignal`,
    /// which a container's `setChanged` reaches: every neighbour of the
    /// container is notified, and when a neighbour is a conductor, the block
    /// beyond it too — that is how a comparator reading a container *through* a
    /// solid block notices the contents change.
    pub fn set_inventory_slot(&mut self, pos: Pos, slot: u8, to: Option<(String, u8)>) {
        if self.write_slot(pos, slot, to) {
            self.poke_container_output(pos);
        }
    }

    /// A jukebox starts playing *between* its inventory change and its
    /// comparator notification. Other callers use set_inventory_slot.
    pub(crate) fn write_slot(&mut self, pos: Pos, slot: u8, to: Option<(String, u8)>) -> bool {
        if self.inv_log.is_none() {
            match to {
                None => {
                    let Some(inv) = self.inventories.get_mut(&pos) else {
                        return false;
                    };
                    let Some(idx) = inv.stacks.iter().position(|s| s.slot == slot && s.count > 0)
                    else {
                        return false;
                    };
                    inv.stacks.swap_remove(idx);
                    self.world.bump_inv_gen_at(pos);
                    return true;
                }
                Some((id, count)) => {
                    let inv = self
                        .inventories
                        .entry(pos)
                        .or_insert_with(|| crate::inventory::Inventory::empty(0));
                    if let Some(existing) = inv.stacks.iter_mut().find(|s| s.slot == slot) {
                        if existing.count == count && existing.id == id {
                            return false;
                        }
                        if existing.id != id {
                            existing.id = id;
                        }
                        existing.count = count;
                        existing.contents = None;
                    } else {
                        inv.stacks.push(crate::inventory::ItemStack {
                            slot,
                            id,
                            count,
                            contents: None,
                        });
                    }
                    self.world.bump_inv_gen_at(pos);
                    return true;
                }
            }
        }
        let from = self.inventory_slot(pos, slot);
        if from == to {
            return false;
        }
        let inventory = self
            .inventories
            .entry(pos)
            .or_insert_with(|| crate::inventory::Inventory::empty(0));
        inventory.stacks.retain(|stack| stack.slot != slot);
        if let Some((id, count)) = &to {
            inventory.stacks.push(crate::inventory::ItemStack {
                slot,
                id: id.clone(),
                count: *count,
                contents: None,
            });
        }
        if let Some(log) = self.inv_log.as_deref_mut() {
            log.push(InventoryChange {
                tick: self.tick,
                pos,
                slot,
                from,
                to,
            });
        }
        self.world.bump_inv_gen_at(pos);
        true
    }

    /// The half of `Level.markAndNotifyBlock` for a block a comparator can
    /// read (`hasAnalogOutputSignal`), between its neighbour and shape updates.
    pub(crate) fn poke_analog_output(&mut self, pos: Pos, state: StateId) {
        if self.behaviours.is_some_and(|table| table.has_analog_output(state)) {
            self.poke_comparators(pos);
            self.drain();
        }
    }

    /// `Level.updateNeighbourForOutputSignal`: tell the comparators beside
    /// `pos`, or one solid block further out.
    pub(crate) fn poke_comparators(&mut self, pos: Pos) {
        let is_comparator = |ctx: &Self, at| {
            ctx.states
                .descriptor(ctx.world.get(at))
                .is_some_and(|d| crate::state::block_name(d) == "minecraft:comparator")
        };
        for dir in [Dir::North, Dir::East, Dir::South, Dir::West] {
            let mut target = pos.offset(dir);
            let solid = self.conductors.get(self.world.get(target).raw() as usize) == Some(&true);
            if solid {
                target = target.offset(dir);
            }
            if is_comparator(self, target) {
                self.notify(target, dir.opposite());
            }
        }
    }

    /// Update comparator outputs even on a failed hopper pull. Vanilla's
    /// tryTakeInItemFromSlot removes and replaces an item, calling setChanged
    /// twice, including when the final slot contents are unchanged.
    pub fn poke_container_output(&mut self, pos: Pos) {
        // The other half of a double chest is poked without being written.
        self.world.record_hybrid_inventory(pos);
        // `Level.updateNeighbourForOutputSignal`: the four *horizontals*, in
        // `Direction.Plane.HORIZONTAL`'s declared order — NORTH, EAST,
        // SOUTH, WEST — not Direction.values(). The order is load-bearing:
        // lithium's comparator_update_collection hangs two comparators off
        // one chest, east and south, and their submission order into the
        // tick queue decides which of two pistons claims a shared redstone
        // block. The vanilla oracle's queue log shows the east one
        // scheduled first (`cuc_trace.json`, order 32 vs 33).
        //
        // 1.21 Level.updateNeighbourForOutputSignal only calls
        // neighborChanged on a comparator. Poking a dropper here resets
        // its quasi-connectivity latch when a hopper transfers an item.
        let notify = |ctx: &mut Self, p, from| {
            if ctx.item_entities.data_version != Some(3953)
                || ctx.states.descriptor(ctx.world.get(p))
                    .is_some_and(|s| s.starts_with("minecraft:comparator["))
            {
                ctx.notify(p, from);
            }
        };
        for dir in [Dir::North, Dir::East, Dir::South, Dir::West] {
            let neighbor = pos.offset(dir);
            notify(self, neighbor, dir.opposite());
            let state = self.world.get(neighbor);
            if self
                .conductors
                .get(state.raw() as usize)
                .copied()
                .unwrap_or(false)
            {
                notify(self, neighbor.offset(dir), dir.opposite());
            }
        }
    }

    /// Schedule a block write for `delay` ticks from now, resolved in the
    /// block-entities phase.
    pub fn defer(
        &mut self,
        pos: Pos,
        state: StateId,
        delay: u64,
        sweep: Option<crate::piston::Sweep>,
    ) {
        self.push_move(pos, state, state, None, None, delay, false, sweep);
    }

    /// `defer`, for the placeholder a piston writes over its own square.
    pub fn defer_source(
        &mut self,
        pos: Pos,
        state: StateId,
        delay: u64,
        sweep: Option<crate::piston::Sweep>,
    ) {
        self.push_move(pos, state, state, None, None, delay, true, sweep);
    }

    /// [`defer_source`](Self::defer_source) for a move whose travelling block
    /// is a piston **arm**.
    ///
    /// `head`/`head_short` are the two forms the game draws it in, and `body`
    /// is the piston left standing in place while the arm moves — which a
    /// retraction has and an extension does not, because an extending piston's
    /// body is already written into the world.
    ///
    /// Nothing in the simulation reads any of them. They exist so a consumer
    /// does not have to know that a retracting piston's body stays put, or
    /// assemble `piston_head` states out of a base's.
    #[allow(clippy::too_many_arguments)]
    pub fn defer_source_arm(
        &mut self,
        pos: Pos,
        state: StateId,
        head: StateId,
        head_short: StateId,
        body: Option<StateId>,
        delay: u64,
        sweep: Option<crate::piston::Sweep>,
    ) {
        self.push_move(pos, state, head, Some(head_short), body, delay, true, sweep);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_move(
        &mut self,
        pos: Pos,
        state: StateId,
        carried: StateId,
        carried_short: Option<StateId>,
        remains: Option<StateId>,
        delay: u64,
        source_piston: bool,
        sweep: Option<crate::piston::Sweep>,
    ) {
        let idx = self.moves.len();
        self.moves.push(PendingMove {
            pos,
            state,
            carried,
            carried_short,
            remains,
            started_on: self.tick,
            resolve_on: self.tick + delay,
            source_piston,
            sweep,
        });
        self.world.move_pos_push(pos, idx, self.moves.len());
    }

    #[inline]
    pub(crate) fn find_move_at(&mut self, pos: Pos) -> Option<usize> {
        self.world.find_move_at(self.moves, pos)
    }

    #[inline]
    pub(crate) fn tombstone_move(&mut self, idx: usize) -> PendingMove {
        let landed = self.moves[idx];
        self.moves[idx].resolve_on = u64::MAX;
        self.world
            .move_pos_tombstone(landed.pos, idx, self.moves.len());
        landed
    }
}

/// How one kind of block behaves.
pub trait BlockBehaviour: Send + Sync {
    /// `updateIndirectNeighbourShapes`: the *diagonal* partners a write must
    /// also shape-update, on top of its six neighbours.
    ///
    /// Only dust overrides this in the game, and it is what makes a staircase
    /// of wire propagate: a wire connected to a block it climbs tells the wire
    /// above and below that block. Without it a diagonal dust line is deaf to
    /// its own neighbours.
    ///
    /// `markAndNotifyBlock` runs it for the *old* state and the new one, so a
    /// connection that has just gone away still notifies what it was reaching.
    fn indirect_shape_targets(&self, _world: &World, _pos: Pos) -> Vec<(Pos, Dir)> {
        Vec::new()
    }

    /// A neighbour of `pos` changed, in direction `from` relative to `pos`.
    fn on_neighbor_changed(&self, _ctx: &mut TickCtx<'_>, _pos: Pos, _from: Dir) {}

    /// A scheduled block tick fired at `pos`.
    fn on_scheduled_tick(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// A scheduled fluid tick fired at `pos` — `FluidState.tick`, dispatched
    /// from the fluid-ticks phase.
    fn on_fluid_tick(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// A **shape** update reached `pos` from `from` — vanilla's `updateShape`.
    ///
    /// A different callback from [`BlockBehaviour::on_neighbor_changed`], and
    /// the distinction is load-bearing: `ObserverBlock` overrides *only* this
    /// one, which is why a structure placement (whose pass runs
    /// `updateFromNeighbourShapes` on every block) pulses every observer
    /// without triggering a single piston.
    fn on_shape_update(&self, _ctx: &mut TickCtx<'_>, _pos: Pos, _from: Dir) {}

    /// A block event fired at `pos`. Returns whether it was handled.
    ///
    /// Vanilla's equivalent returns a boolean that decides whether the event
    /// counts as consumed, which matters for pistons.
    fn on_block_event(&self, _ctx: &mut TickCtx<'_>, _pos: Pos, _id: u8, _param: u8) -> bool {
        false
    }

    /// A player right-clicked this block with an empty hand.
    ///
    /// Mirrors vanilla's `useWithoutItem`. Most blocks do nothing, hence the
    /// default; a note block cycles its pitch, which is what makes a *manual*
    /// contraption manual.
    fn on_used(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// This block's entity ticks every game tick in the block-entities phase.
    ///
    /// Only hoppers so far. The dispatch order is the ticker registration
    /// order — vanilla's `tickBlockEntities` walks its list in insertion order,
    /// which for a placed structure is block order.
    fn on_block_entity_tick(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// Whether this block registers a ticking block entity.
    fn ticks_as_block_entity(&self) -> bool {
        false
    }

    /// Whether this block listens for vibrations. It must tick as a block
    /// entity too.
    fn hears_vibrations(&self) -> bool {
        false
    }

    /// Something at `origin` made a vibration of `frequency`.
    fn on_vibration(&self, _ctx: &mut TickCtx<'_>, _pos: Pos, _origin: [f64; 3], _frequency: u8) {}

    /// An entity is inside this block's cell — vanilla's `entityInside`,
    /// dispatched after entity movement for every cell an item overlaps.
    fn on_entity_inside(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// Called after this block's *state* changes in place.
    ///
    /// `onPlace` runs on every `setBlockState`, not only on a genuine
    /// placement — which is why `PistonBaseBlock.onPlace` opens with
    /// `!oldState.is(block)` and `RedstoneTorchBlock.onPlace` does not. The
    /// guarded ones are modelled by leaving this at its default; the unguarded
    /// ones implement it, and it fires on every write.
    ///
    /// A torch lighting is the case that forced it: `notifyNeighbors` reaches
    /// two blocks out, and without it the piston standing on the block above a
    /// torch never hears that the torch came on.
    fn on_state_changed(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// Whether this block, falling, can come to rest at `pos` (`canSurvive`).
    fn can_land(&self, _ctx: &TickCtx<'_>, _pos: Pos) -> bool {
        true
    }

    /// `Fallable.onLand`: this block fell to `pos`, where `replaced` was.
    fn on_landed(&self, _ctx: &mut TickCtx<'_>, _pos: Pos, _replaced: StateId) {}

    /// This block was just replaced by a *different* block — vanilla's
    /// `onRemove`, which `LevelChunk.setBlockState` only calls when the
    /// block identity changes, never on a state flip of the same block.
    /// Dust needs it: `RedStoneWireBlock.onRemove` updates the neighbours
    /// of each of its six neighbours, and a torch two steps away relights
    /// on exactly that sweep when an explosion eats the wire.
    fn on_removed(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// This block was just written into the world by a completed piston move.
    ///
    /// Mirrors the `onPlace` a landed block receives from vanilla's `setBlock`.
    /// The one behaviour that needs it so far: an observer that lands still
    /// mid-pulse, with its turn-off tick stranded at its old position, clears
    /// its own powered flag (captured: `flying_machine.json`, tick 3).
    fn on_placed(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// Redstone power this block emits toward `dir`, 0-15.
    fn redstone_power(&self, _world: &World, _pos: Pos, _dir: Dir) -> u8 {
        0
    }

    /// A random tick landed on this block — `Block.randomTick`. Only blocks
    /// with random-tick behaviour (ice melting) implement it; the pass runs
    /// only when [`randomTickSpeed`](crate::Simulation::set_random_ticks) is
    /// nonzero.
    fn on_random_tick(&self, _ctx: &mut TickCtx<'_>, _pos: Pos) {}

    /// Whether [`on_random_tick`](Self::on_random_tick) does anything. The pass
    /// is skipped while no registered built-in block says so; a behaviour added
    /// through [`BehaviourTable::register`] is always asked.
    fn ticks_randomly(&self) -> bool {
        false
    }

    /// Output facing of a topology-mutating dispenser (places shulkers/buckets),
    /// if this behaviour is a dispenser.
    fn dispenser_facing(&self) -> Option<Dir> {
        None
    }

    /// A short name for traces and diagnostics.
    fn name(&self) -> &'static str;
}

/// One pre-resolved command-block program — the world-edit shapes an
/// impulse command block can run headlessly. Commands outside this set
/// (summon, data, queries) simply have no program: their block powers on
/// and executes nothing, which is also what an unparseable command does
/// in game.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CommandProgram {
    /// `setblock ~dx ~dy ~dz <state>`: one write, relative to the block.
    SetBlock {
        /// Offset from the command block.
        offset: (i32, i32, i32),
        /// The pre-interned state to write.
        state: StateId,
    },
    /// `fill ~.. ~.. ~.. <state>`: every cell of the inclusive box between
    /// the two relative corners.
    Fill {
        /// First corner, relative to the command block.
        a: (i32, i32, i32),
        /// Second corner, relative to the command block.
        b: (i32, i32, i32),
        /// The pre-interned state to write.
        state: StateId,
    },
    /// `summon <kind> ~dx ~dy ~dz [{fuse:N}]`: queue an entity spawn at the
    /// block's centre plus the offset. The spawn lands next entity pass.
    Summon {
        /// Normalised entity id, interned like the item names.
        kind: &'static str,
        /// Offset from the block centre.
        offset: [f64; 3],
        /// A `{fuse:N}` tag, when present.
        fuse: Option<i32>,
    },
    /// `data merge entity @e[type=item,distance=..N,limit=1] {Item:{id: X}}`:
    /// retype the nearest item entity within `radius` of the block.
    RetypeNearestItem {
        /// Selector radius in blocks.
        radius: f64,
        /// The item id to write. Boxed str keeps the enum `Copy`-adjacent
        /// cheap without a full `String` clone per dispatch.
        item: &'static str,
    },
}

/// A block that does nothing at all.
///
/// Used for air, and for genuinely inert building blocks once they are known to
/// be inert. Registering something here is an assertion that it has no
/// behaviour — not a shortcut for "not implemented yet", which is what
/// [`BehaviourTable::unknown`] is for.
#[derive(Debug, Clone, Copy)]
pub struct Inert(&'static str);

impl Inert {
    /// An inert behaviour reported under `name`.
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }
}

impl BlockBehaviour for Inert {
    fn name(&self) -> &'static str {
        self.0
    }
}

/// Compact 1-byte/StateId neighbor-update action codes (L1-resident).
const NB_ACT_SKIP: u8 = 0;
const NB_ACT_WATER: u8 = 1;
const NB_ACT_WIRE: u8 = 2;
const NB_ACT_PISTON: u8 = 3;
const NB_ACT_OTHER: u8 = 4;
const NB_ACT_UNKNOWN: u8 = 5;

/// Compact 1-byte/StateId shape-update action codes (L1-resident).
/// `0` = skip, `1..=6` = unpowered vanilla observer watching `Dir as u8 + 1`,
/// `8` = other shape listener, `9` = unregistered.
const SHAPE_ACT_SKIP: u8 = 0;
const SHAPE_ACT_OTHER: u8 = 8;
const SHAPE_ACT_UNKNOWN: u8 = 9;

/// Chunk-level conservative listener masks (stored in 4-bit nibbles per 4×4×4 subchunk).
pub(crate) const CHUNK_HAS_NB_LISTENER: u8 = 1 << 0;
pub(crate) const CHUNK_HAS_SHAPE_LISTENER: u8 = 1 << 1;
pub(crate) const CHUNK_HAS_WIRE_SHAPE_WATCHER: u8 = 1 << 2;
pub(crate) const CHUNK_HAS_COMPARATOR: u8 = 1 << 3;
const CHUNK_ALL_LISTENERS: u8 = CHUNK_HAS_NB_LISTENER
    | CHUNK_HAS_SHAPE_LISTENER
    | CHUNK_HAS_WIRE_SHAPE_WATCHER
    | CHUNK_HAS_COMPARATOR;
///
/// Any publicly registered custom [`BlockBehaviour`] receives the conservative
/// full mask so every override executes identically; audited vanilla behaviours
/// opt into tighter masks that skip known no-op callbacks on hot update paths.
pub(crate) const FLAG_REGISTERED: u16 = 1 << 0;
pub(crate) const FLAG_INERT: u16 = 1 << 1;
pub(crate) const FLAG_TICKER: u16 = 1 << 2;
pub(crate) const FLAG_INDIRECT_SHAPES: u16 = 1 << 3;
pub(crate) const FLAG_NO_SHAPE_UPDATE: u16 = 1 << 4;
pub(crate) const FLAG_NO_NEIGHBOR: u16 = 1 << 5;
pub(crate) const FLAG_HAS_ON_REMOVED: u16 = 1 << 6;
pub(crate) const FLAG_HAS_ON_STATE_CHANGED: u16 = 1 << 7;
/// Set on any state whose `on_shape_update` could observe an adjacent wire's
/// `power` change (e.g. Observer, Leaves, CrossCollision, Wall, Falling, or
/// any custom `Dynamic` behaviour).
pub(crate) const FLAG_SHAPE_WATCHES_WIRE_POWER: u16 = 1 << 8;
/// Set on vanilla scheduled-tick logic components whose `on_neighbor_changed`
/// only schedules ticks based on settled signal levels (Repeater, Comparator,
/// Torch, Lamp). Used by wire-net collapsing to prove exact vanilla equivalence.
pub(crate) const FLAG_SIMPLE_WIRE_LISTENER: u16 = 1 << 9;
/// Set on vanilla pistons (normal and sticky) for fast zero-allocation
/// piston-density pre-checks in `wire_net`.
pub(crate) const FLAG_PISTON: u16 = 1 << 10;
/// Set on blocks that implement `on_entity_inside` (pressure plates, weighted
/// plates, detector rails, tripwire, or any custom `Dynamic` behaviour).
pub(crate) const FLAG_HAS_ENTITY_INSIDE: u16 = 1 << 11;
/// Set on dynamic boundary blocks whose same-block state transitions never
/// alter redstone topology, conduction, or wire shapes (Hopper, Dropper,
/// Dispenser, Crafter, NoteBlock, PoweredRail, ActivatorRail).
pub(crate) const FLAG_NON_TOPO_BOUNDARY: u16 = 1 << 12;
/// Set on `minecraft:hopper[enabled=false,...]` for O(1) idle-hopper checks
/// without string descriptor lookups.
pub(crate) const FLAG_HOPPER_DISABLED: u16 = 1 << 13;
/// Set on plain `minecraft:water` blocks so `notify_batch` can inline
/// `Water::on_neighbor_changed` (`schedule_fluid`) without dynamic dispatch.
pub(crate) const FLAG_PLAIN_WATER: u16 = 1 << 14;
/// Set on vanilla piston bases (`minecraft:piston` / `minecraft:sticky_piston`)
/// so landed pistons skip redundant duplicate `checkIfExtend` self-notifications.
pub(crate) const FLAG_VANILLA_PISTON: u16 = 1 << 15;

/// Classification of a registered state for the live compiled tick engine.
#[cfg(feature = "live-wire-plans")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum CompiledCellKind {
    Inert,
    Wire,
    Repeater {
        facing: Dir,
        delay: u8,
        powered: bool,
        locked: bool,
        unlocked: crate::components::StatePair,
        locked_states: crate::components::StatePair,
    },
    Comparator {
        facing: Dir,
        powered: bool,
        subtract: bool,
        states: crate::components::StatePair,
    },
    Torch {
        attached: Dir,
        lit: bool,
        states: crate::components::StatePair,
    },
    Lamp {
        lit: bool,
        states: crate::components::StatePair,
    },
    Lever {
        attached: Dir,
        powered: bool,
        states: crate::components::StatePair,
    },
    Button {
        attached: Dir,
        powered: bool,
        duration: u8,
        states: crate::components::StatePair,
    },
    Observer {
        facing: Dir,
        powered: bool,
        states: crate::components::StatePair,
    },
    ExternalSource {
        powered: bool,
        current: StateId,
    },
    Target {
        power: u8,
    },
    Boundary {
        is_piston: bool,
        push_dir: Option<Dir>,
    },
    Unregistered,
}

enum RegisteredBehaviour {
    Dynamic(Box<dyn BlockBehaviour>),
    VanillaWire(crate::wire::Wire<std::sync::Arc<crate::vanilla::VanillaRules>>),
    VanillaRepeater(crate::components::Repeater<std::sync::Arc<crate::vanilla::VanillaRules>>),
    VanillaComparator(crate::components::Comparator<std::sync::Arc<crate::vanilla::VanillaRules>>),
    VanillaTorch(crate::components::Torch<std::sync::Arc<crate::vanilla::VanillaRules>>),
    VanillaObserver(crate::observer::Observer),
    VanillaLamp(crate::components::Lamp<std::sync::Arc<crate::vanilla::VanillaRules>>),
    VanillaLever(crate::components::Lever<std::sync::Arc<crate::vanilla::VanillaRules>>),
    VanillaButton(crate::components::Button<std::sync::Arc<crate::vanilla::VanillaRules>>),
    VanillaPiston(
        Box<
            crate::piston::Piston<
                std::sync::Arc<crate::vanilla::VanillaRules>,
                std::sync::Arc<crate::vanilla::VanillaRules>,
            >,
        >,
    ),
    VanillaPistonHead(crate::piston::FastPistonHead),
    Inert(Inert),
}

impl RegisteredBehaviour {
    #[inline]
    fn as_behaviour(&self) -> &dyn BlockBehaviour {
        match self {
            Self::Dynamic(behaviour) => behaviour.as_ref(),
            Self::VanillaWire(wire) => wire,
            Self::VanillaRepeater(repeater) => repeater,
            Self::VanillaComparator(comparator) => comparator,
            Self::VanillaTorch(torch) => torch,
            Self::VanillaObserver(observer) => observer,
            Self::VanillaLamp(lamp) => lamp,
            Self::VanillaLever(lever) => lever,
            Self::VanillaButton(button) => button,
            Self::VanillaPiston(piston) => piston.as_ref(),
            Self::VanillaPistonHead(head) => head,
            Self::Inert(inert) => inert,
        }
    }
}

/// Dispatch from a [`StateId`] to its behaviour.
///
/// Lookup is a flat `Vec` index rather than a map: it happens on every event of
/// every tick, and this is the hot path.
pub struct BehaviourTable {
    /// Whether any custom (non-vanilla) behaviour was registered via `register()`.
    pub(crate) has_custom: bool,
    /// Indexed by `StateId`; `None` means unregistered.
    entries: Vec<Option<RegisteredBehaviour>>,
    /// Compact 2-byte capability mask per `StateId` for L1-cache-resident
    /// pruning of inert/no-op dispatches.
    flags: Vec<u16>,
    /// Compact 1-byte/StateId neighbor-update action code (`NB_ACT_*`).
    nb_action: Vec<u8>,
    /// Compact 1-byte/StateId shape-update action code (`SHAPE_ACT_*` or `1..=6` unpowered observer).
    shape_action: Vec<u8>,
    /// Pointer identity (`VanillaRules::power_info_slice().as_ptr() as usize`)
    /// matching `power_emit_mask`, or `0` if no vanilla power rules are installed.
    power_rules_ptr: usize,
    /// Monotonic version bumped whenever `entries`/`flags` or `power_emit_mask` change.
    chunk_meta_version: u64,
    /// Per-`StateId` packed `u32`: low 16 bits = `power_emit` (`0x0001` non-wire,
    /// `0x0100` lit wire), bits `16..20` = `CHUNK_HAS_*` listener bits.
    power_emit_mask: Vec<u32>,
    /// Per `StateId`, whether the block has an analog output for comparators
    /// to read. Empty if no vanilla rules are installed.
    analog_output: Vec<bool>,
    /// Whether any registered state implements `ticks_as_block_entity`.
    any_tickers: bool,
    /// The rules `register_all` read off this build.
    pub(crate) installed_rules: Option<std::sync::Arc<crate::vanilla::VanillaRules>>,
    /// Whether any registered state implements `hears_vibrations`.
    pub(crate) any_listeners: bool,
    /// States that react to random ticks: ice, and anything custom.
    random_tickers: Vec<StateId>,
    /// Whether any registered state implements `on_entity_inside`.
    pub(crate) any_entity_inside: bool,
    /// States seen with no behaviour, in a deterministic order.
    ///
    /// Interior mutability is avoided on purpose — recording goes through
    /// `&mut self` at registration/report time, so the hot dispatch path stays a
    /// plain immutable index.
    unknown: BTreeSet<StateId>,
}

impl BehaviourTable {
    /// A table with air registered inert and nothing else.
    pub fn new() -> Self {
        let mut table = Self {
            has_custom: false,
            entries: Vec::new(),
            flags: Vec::new(),
            nb_action: Vec::new(),
            shape_action: Vec::new(),
            power_rules_ptr: 0,
            chunk_meta_version: 1,
            power_emit_mask: Vec::new(),
            analog_output: Vec::new(),
            any_tickers: false,
            installed_rules: None,
            any_listeners: false,
            random_tickers: Vec::new(),
            any_entity_inside: false,
            unknown: BTreeSet::new(),
        };
        table.register_inert(StateId::AIR, Inert::new("air"));
        table
    }

    /// Register `behaviour` for `state`, replacing any previous entry.
    pub fn register(&mut self, state: StateId, behaviour: Box<dyn BlockBehaviour>) {
        self.has_custom = true;
        let mut flags = FLAG_REGISTERED
            | FLAG_INDIRECT_SHAPES
            | FLAG_HAS_ON_REMOVED
            | FLAG_HAS_ON_STATE_CHANGED
            | FLAG_SHAPE_WATCHES_WIRE_POWER
            | FLAG_HAS_ENTITY_INSIDE;
        if behaviour.ticks_as_block_entity() {
            flags |= FLAG_TICKER;
        }
        self.register_entry(state, RegisteredBehaviour::Dynamic(behaviour), flags);
        if !self.ticks_randomly(state) {
            self.random_tickers.push(state);
        }
    }

    /// Register an inert vanilla behaviour without heap boxing.
    pub(crate) fn register_inert(&mut self, state: StateId, inert: Inert) {
        self.register_entry(
            state,
            RegisteredBehaviour::Inert(inert),
            FLAG_REGISTERED | FLAG_INERT | FLAG_NO_SHAPE_UPDATE | FLAG_NO_NEIGHBOR,
        );
    }

    /// Register an audited vanilla behaviour with exact capability flags.
    pub(crate) fn register_vanilla(
        &mut self,
        state: StateId,
        behaviour: Box<dyn BlockBehaviour>,
        extra_flags: u16,
    ) {
        let mut flags = FLAG_REGISTERED | extra_flags;
        if behaviour.ticks_as_block_entity() {
            flags |= FLAG_TICKER;
        }
        self.register_entry(state, RegisteredBehaviour::Dynamic(behaviour), flags);
    }

    fn register_entry(&mut self, state: StateId, behaviour: RegisteredBehaviour, flags: u16) {
        let index = state.raw() as usize;
        if self.entries.len() <= index {
            self.entries.resize_with(index + 1, || None);
            self.flags.resize(index + 1, 0);
            self.nb_action.resize(index + 1, NB_ACT_UNKNOWN);
            self.shape_action.resize(index + 1, SHAPE_ACT_UNKNOWN);
        }
        if flags & FLAG_TICKER != 0 {
            self.any_tickers = true;
        }
        if flags & FLAG_HAS_ENTITY_INSIDE != 0 {
            self.any_entity_inside = true;
        }
        let flags = if matches!(&behaviour, RegisteredBehaviour::VanillaPiston(_)) {
            flags | FLAG_VANILLA_PISTON
        } else {
            flags
        };
        self.nb_action[index] = if flags & (FLAG_INERT | FLAG_NO_NEIGHBOR) != 0 {
            NB_ACT_SKIP
        } else if flags & FLAG_PLAIN_WATER != 0 {
            NB_ACT_WATER
        } else {
            match &behaviour {
                RegisteredBehaviour::VanillaWire(_) => NB_ACT_WIRE,
                RegisteredBehaviour::VanillaPiston(_) => NB_ACT_PISTON,
                _ => NB_ACT_OTHER,
            }
        };
        self.shape_action[index] = if flags & (FLAG_INERT | FLAG_NO_SHAPE_UPDATE) != 0 {
            SHAPE_ACT_SKIP
        } else {
            match &behaviour {
                RegisteredBehaviour::VanillaObserver(o) => {
                    if o.powered {
                        SHAPE_ACT_SKIP
                    } else {
                        o.facing as u8 + 1
                    }
                }
                _ => SHAPE_ACT_OTHER,
            }
        };
        if matches!(&behaviour, RegisteredBehaviour::Dynamic(b) if b.hears_vibrations()) {
            self.any_listeners = true;
        }
        self.random_tickers.retain(|&s| s != state);
        if matches!(&behaviour, RegisteredBehaviour::Dynamic(b) if b.ticks_randomly()) {
            self.random_tickers.push(state);
        }
        let is_comp = matches!(behaviour, RegisteredBehaviour::VanillaComparator(_));
        self.entries[index] = Some(behaviour);
        self.flags[index] = flags;
        self.unknown.remove(&state);
        self.chunk_meta_version = self.chunk_meta_version.wrapping_add(1);
        if self.power_rules_ptr != 0 {
            if self.power_emit_mask.len() <= index {
                self.power_emit_mask
                    .resize(index + 1, u32::from(CHUNK_ALL_LISTENERS) << 16);
            }
            let lbits = Self::listener_bits_for_entry(
                flags,
                self.nb_action[index],
                self.shape_action[index],
                is_comp,
            );
            let kind_bits = (u32::from(flags & FLAG_PISTON != 0) << 20)
                | (u32::from(self.nb_action[index] == NB_ACT_WIRE) << 21);
            let prev_affects = self.power_emit_mask[index] & crate::world::POWER_AFFECTS_BIT;
            let affects = if prev_affects != 0 || (flags & FLAG_INERT == 0) {
                crate::world::POWER_AFFECTS_BIT
            } else {
                0
            };
            self.power_emit_mask[index] =
                (self.power_emit_mask[index] & 0xFFFF) | (u32::from(lbits) << 16) | kind_bits | affects;
        }
    }

    #[inline(always)]
    fn listener_bits_for_entry(flags: u16, nb_act: u8, shape_act: u8, is_comp: bool) -> u8 {
        if flags == 0 {
            return CHUNK_ALL_LISTENERS;
        }
        let mut b = 0u8;
        if nb_act != NB_ACT_SKIP {
            b |= CHUNK_HAS_NB_LISTENER;
        }
        if shape_act != SHAPE_ACT_SKIP {
            b |= CHUNK_HAS_SHAPE_LISTENER;
            if flags & FLAG_SHAPE_WATCHES_WIRE_POWER != 0 {
                b |= CHUNK_HAS_WIRE_SHAPE_WATCHER;
            }
        }
        if is_comp {
            b |= CHUNK_HAS_COMPARATOR;
        }
        b
    }

    /// Only the vanilla installer opts into typed dispatch. Public/custom
    /// registration always replaces this with a dynamic entry, including when
    /// the descriptor or StateId happens to describe redstone wire.
    pub(crate) fn register_vanilla_wire(
        &mut self,
        state: StateId,
        wire: crate::wire::Wire<std::sync::Arc<crate::vanilla::VanillaRules>>,
    ) {
        // A 4-way cross wire recomputes all four sides on any horizontal shape
        // update (`RedStoneWireBlock.updateShape`), so even a power-only write
        // on a neighbouring wire can reshape an unsettled cross wire.
        let is_cross =
            (wire.rules.info(state) >> crate::vanilla::SHIFT_WIRE_SIDES) & 0b1111 == 0b1111;
        let flags = FLAG_REGISTERED
            | FLAG_INDIRECT_SHAPES
            | FLAG_HAS_ON_REMOVED
            | if is_cross {
                FLAG_SHAPE_WATCHES_WIRE_POWER
            } else {
                0
            };
        self.register_entry(state, RegisteredBehaviour::VanillaWire(wire), flags);
    }

    pub(crate) fn register_vanilla_repeater(
        &mut self,
        state: StateId,
        repeater: crate::components::Repeater<std::sync::Arc<crate::vanilla::VanillaRules>>,
    ) {
        self.register_entry(
            state,
            RegisteredBehaviour::VanillaRepeater(repeater),
            FLAG_REGISTERED | FLAG_SIMPLE_WIRE_LISTENER | FLAG_HAS_ON_REMOVED,
        );
    }

    pub(crate) fn register_vanilla_comparator(
        &mut self,
        state: StateId,
        comparator: crate::components::Comparator<std::sync::Arc<crate::vanilla::VanillaRules>>,
    ) {
        self.register_entry(
            state,
            RegisteredBehaviour::VanillaComparator(comparator),
            FLAG_REGISTERED
                | FLAG_NO_SHAPE_UPDATE
                | FLAG_SIMPLE_WIRE_LISTENER
                | FLAG_HAS_ON_REMOVED,
        );
    }

    pub(crate) fn register_vanilla_torch(
        &mut self,
        state: StateId,
        torch: crate::components::Torch<std::sync::Arc<crate::vanilla::VanillaRules>>,
    ) {
        self.register_entry(
            state,
            RegisteredBehaviour::VanillaTorch(torch),
            FLAG_REGISTERED
                | FLAG_NO_SHAPE_UPDATE
                | FLAG_HAS_ON_STATE_CHANGED
                | FLAG_HAS_ON_REMOVED
                | FLAG_SIMPLE_WIRE_LISTENER,
        );
    }

    pub(crate) fn register_vanilla_observer(
        &mut self,
        state: StateId,
        observer: crate::observer::Observer,
    ) {
        self.register_entry(
            state,
            RegisteredBehaviour::VanillaObserver(observer),
            FLAG_REGISTERED
                | FLAG_NO_NEIGHBOR
                | FLAG_HAS_ON_REMOVED
                | FLAG_SHAPE_WATCHES_WIRE_POWER,
        );
    }

    pub(crate) fn register_vanilla_lamp(
        &mut self,
        state: StateId,
        lamp: crate::components::Lamp<std::sync::Arc<crate::vanilla::VanillaRules>>,
    ) {
        self.register_entry(
            state,
            RegisteredBehaviour::VanillaLamp(lamp),
            FLAG_REGISTERED | FLAG_NO_SHAPE_UPDATE | FLAG_SIMPLE_WIRE_LISTENER,
        );
    }

    pub(crate) fn register_vanilla_lever(
        &mut self,
        state: StateId,
        lever: crate::components::Lever<std::sync::Arc<crate::vanilla::VanillaRules>>,
    ) {
        self.register_entry(
            state,
            RegisteredBehaviour::VanillaLever(lever),
            FLAG_REGISTERED | FLAG_NO_NEIGHBOR | FLAG_HAS_ON_REMOVED,
        );
    }

    pub(crate) fn register_vanilla_button(
        &mut self,
        state: StateId,
        button: crate::components::Button<std::sync::Arc<crate::vanilla::VanillaRules>>,
    ) {
        let mut flags = FLAG_REGISTERED | FLAG_NO_NEIGHBOR | FLAG_HAS_ON_REMOVED;
        if button.wooden {
            flags |= FLAG_HAS_ENTITY_INSIDE;
        }
        self.register_entry(state, RegisteredBehaviour::VanillaButton(button), flags);
    }

    pub(crate) fn register_vanilla_piston(
        &mut self,
        state: StateId,
        piston: crate::piston::Piston<
            std::sync::Arc<crate::vanilla::VanillaRules>,
            std::sync::Arc<crate::vanilla::VanillaRules>,
        >,
    ) {
        self.register_entry(
            state,
            RegisteredBehaviour::VanillaPiston(Box::new(piston)),
            FLAG_REGISTERED | FLAG_NO_SHAPE_UPDATE | FLAG_PISTON,
        );
    }

    pub(crate) fn register_vanilla_piston_head(
        &mut self,
        state: StateId,
        head: crate::piston::FastPistonHead,
    ) {
        self.register_entry(
            state,
            RegisteredBehaviour::VanillaPistonHead(head),
            FLAG_REGISTERED | FLAG_HAS_ON_REMOVED,
        );
    }

    #[inline]
    pub(crate) fn flags_of(&self, state: StateId) -> u16 {
        self.flags.get(state.raw() as usize).copied().unwrap_or(0)
    }

    #[inline(always)]
    pub(crate) fn flags_slice(&self) -> &[u16] {
        &self.flags
    }

    #[inline(always)]
    pub(crate) fn nb_action_slice(&self) -> &[u8] {
        &self.nb_action
    }

    #[inline(always)]
    pub(crate) fn shape_action_slice(&self) -> &[u8] {
        &self.shape_action
    }

    pub(crate) fn set_power_emit_mask(&mut self, rules_ptr: usize, mask: Vec<u32>) {
        self.power_rules_ptr = rules_ptr;
        let len = mask.len().max(self.flags.len());
        let mut packed = Vec::with_capacity(len);
        for raw in 0..len {
            let p = mask.get(raw).copied().unwrap_or(if raw == 0 {
                0
            } else {
                crate::world::POWER_AFFECTS_BIT
            });
            let fl = self.flags.get(raw).copied().unwrap_or(0);
            let nb_act = self.nb_action.get(raw).copied().unwrap_or(NB_ACT_UNKNOWN);
            let sh_act = self
                .shape_action
                .get(raw)
                .copied()
                .unwrap_or(SHAPE_ACT_UNKNOWN);
            let is_comp = matches!(
                self.entries.get(raw),
                Some(Some(RegisteredBehaviour::VanillaComparator(_)))
            );
            let l = Self::listener_bits_for_entry(fl, nb_act, sh_act, is_comp);
            let kind_bits = (u32::from(fl & FLAG_PISTON != 0) << 20)
                | (u32::from(nb_act == NB_ACT_WIRE) << 21);
            packed.push((p & (0xFFFF | crate::world::POWER_AFFECTS_BIT)) | (u32::from(l) << 16) | kind_bits);
        }
        self.power_emit_mask = packed;
        self.chunk_meta_version = self.chunk_meta_version.wrapping_add(1);
    }

    /// Re-sync packed listener bits in `power_emit_mask` after all behaviours
    /// have been registered (called lazily once per registration batch).
    #[inline]
    pub(crate) fn chunk_meta_version(&self) -> u64 {
        self.chunk_meta_version
    }

    #[inline(always)]
    pub(crate) fn power_rules_ptr(&self) -> usize {
        self.power_rules_ptr
    }

    #[inline(always)]
    pub(crate) fn power_emit_mask(&self) -> &[u32] {
        &self.power_emit_mask
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn is_vanilla_lamp(&self, state: StateId) -> bool {
        matches!(
            self.entries.get(state.raw() as usize).and_then(Option::as_ref),
            Some(RegisteredBehaviour::VanillaLamp(_))
        )
    }

    pub(crate) fn vanilla_rules(&self) -> Option<std::sync::Arc<crate::vanilla::VanillaRules>> {
        for entry in self.entries.iter().flatten() {
            match entry {
                RegisteredBehaviour::VanillaWire(w) => return Some(w.rules.clone()),
                RegisteredBehaviour::VanillaRepeater(r) => return Some(r.power.clone()),
                RegisteredBehaviour::VanillaComparator(c) => return Some(c.power.clone()),
                RegisteredBehaviour::VanillaTorch(t) => return Some(t.power.clone()),
                RegisteredBehaviour::VanillaLamp(l) => return Some(l.power.clone()),
                RegisteredBehaviour::VanillaButton(b) => return Some(b.power.clone()),
                RegisteredBehaviour::VanillaPiston(p) => return Some(p.power.clone()),
                _ => {}
            }
        }
        self.installed_rules.clone()
    }

    /// Whether a repeater locking or unlocking is all that happened: that write is silent.
    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn only_locks(&self, from: StateId, to: StateId) -> bool {
        matches!(
            self.entries.get(from.raw() as usize),
            Some(Some(RegisteredBehaviour::VanillaRepeater(r))) if r.locked_twin == Some(to)
        )
    }

    #[cfg(feature = "live-wire-plans")]
    #[inline]
    pub(crate) fn classify_for_compiled(&self, state: StateId) -> CompiledCellKind {
        let Some(entry) = self.entries.get(state.raw() as usize).and_then(Option::as_ref) else {
            return if state == StateId::AIR {
                CompiledCellKind::Inert
            } else {
                CompiledCellKind::Boundary {
                    is_piston: false,
                    push_dir: None,
                }
            };
        };
        match entry {
            RegisteredBehaviour::Inert(_) => CompiledCellKind::Inert,
            RegisteredBehaviour::VanillaWire(_) => CompiledCellKind::Wire,
            RegisteredBehaviour::VanillaRepeater(r) => {
                // Find the 4-state table [off_unlocked, on_unlocked, off_locked, on_locked].
                let off_twin = self
                    .entries
                    .get(r.states.off.raw() as usize)
                    .and_then(Option::as_ref)
                    .and_then(|e| match e {
                        RegisteredBehaviour::VanillaRepeater(x) => x.locked_twin,
                        _ => None,
                    });
                let on_twin = self
                    .entries
                    .get(r.states.on.raw() as usize)
                    .and_then(Option::as_ref)
                    .and_then(|e| match e {
                        RegisteredBehaviour::VanillaRepeater(x) => x.locked_twin,
                        _ => None,
                    });
                let (unlocked, locked) = if r.locked {
                    (
                        crate::components::StatePair {
                            off: off_twin.unwrap_or(r.states.off),
                            on: on_twin.unwrap_or(r.states.on),
                        },
                        r.states,
                    )
                } else {
                    (
                        r.states,
                        crate::components::StatePair {
                            off: off_twin.unwrap_or(r.states.off),
                            on: on_twin.unwrap_or(r.states.on),
                        },
                    )
                };
                CompiledCellKind::Repeater {
                    facing: r.facing,
                    delay: r.delay * 2,
                    powered: r.powered,
                    locked: r.locked,
                    unlocked,
                    locked_states: locked,
                }
            }
            RegisteredBehaviour::VanillaComparator(c) => CompiledCellKind::Comparator {
                facing: c.facing,
                powered: c.powered,
                subtract: c.mode == crate::components::ComparatorMode::Subtract,
                states: c.states,
            },
            RegisteredBehaviour::VanillaTorch(t) => CompiledCellKind::Torch {
                attached: t.attached,
                lit: t.lit,
                states: t.states,
            },
            RegisteredBehaviour::VanillaLamp(l) => CompiledCellKind::Lamp {
                lit: l.lit,
                states: l.states,
            },
            RegisteredBehaviour::VanillaLever(l) => CompiledCellKind::Lever {
                attached: l.attached,
                powered: l.powered,
                states: l.states,
            },
            RegisteredBehaviour::VanillaButton(b) => CompiledCellKind::Button {
                attached: b.attached,
                powered: b.powered,
                duration: b.duration as u8,
                states: b.states,
            },
            RegisteredBehaviour::VanillaPiston(p) => CompiledCellKind::Boundary {
                is_piston: true,
                push_dir: Some(p.facing),
            },
            RegisteredBehaviour::VanillaObserver(o) => CompiledCellKind::Observer {
                facing: o.facing,
                powered: o.powered,
                states: o.states,
            },
            RegisteredBehaviour::VanillaPistonHead(_) => CompiledCellKind::Boundary {
                is_piston: false,
                push_dir: None,
            },
            RegisteredBehaviour::Dynamic(b) => {
                if b.name() == "target" {
                    let power = self
                        .vanilla_rules()
                        .and_then(|r| {
                            r.power_info_arc()
                                .get(state.raw() as usize)
                                .map(|&v| ((v >> crate::vanilla::SHIFT_LEVEL) & 15) as u8)
                        })
                        .unwrap_or(0);
                    CompiledCellKind::Target { power }
                } else {
                    CompiledCellKind::Boundary {
                        is_piston: false,
                        push_dir: b.dispenser_facing(),
                    }
                }
            }
        }
    }

    #[inline]
    pub(crate) fn comparator_at(
        &self,
        state: StateId,
    ) -> Option<&crate::components::Comparator<std::sync::Arc<crate::vanilla::VanillaRules>>> {
        match self.entries.get(state.raw() as usize)?.as_ref()? {
            RegisteredBehaviour::VanillaComparator(c) => Some(c),
            _ => None,
        }
    }

    pub(crate) fn has_random_tickers(&self) -> bool {
        !self.random_tickers.is_empty()
    }

    #[inline]
    pub(crate) fn ticks_randomly(&self, state: StateId) -> bool {
        self.random_tickers.contains(&state)
    }

    pub(crate) fn has_any_tickers(&self) -> bool {
        self.any_tickers
    }

    #[inline]
    pub(crate) fn is_ticker(&self, state: StateId) -> bool {
        self.flags_of(state) & FLAG_TICKER != 0
    }

    #[inline]
    pub(crate) fn has_indirect_shapes(&self, state: StateId) -> bool {
        self.flags_of(state) & FLAG_INDIRECT_SHAPES != 0
    }

    pub(crate) fn set_analog_output(&mut self, analog_output: Vec<bool>) {
        self.analog_output = analog_output;
    }

    #[inline]
    pub(crate) fn has_analog_output(&self, state: StateId) -> bool {
        self.analog_output.get(state.raw() as usize) == Some(&true)
    }

    #[inline]
    pub(crate) fn has_on_removed(&self, state: StateId) -> bool {
        self.flags_of(state) & FLAG_HAS_ON_REMOVED != 0
    }

    #[inline]
    pub(crate) fn has_on_state_changed(&self, state: StateId) -> bool {
        self.flags_of(state) & FLAG_HAS_ON_STATE_CHANGED != 0
    }

    #[inline(always)]
    pub(crate) fn dispatch_neighbor_at(
        &self,
        state: StateId,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        from: Dir,
        world_idx: usize,
    ) {
        let Some(entry) = self.entries[state.raw() as usize].as_ref() else {
            return;
        };
        match entry {
            RegisteredBehaviour::VanillaWire(wire) => {
                wire.on_neighbor_changed_vanilla_at(ctx, pos, from, world_idx);
            }
            RegisteredBehaviour::VanillaPiston(piston) => {
                piston.on_neighbor_changed_at(ctx, pos, from, world_idx);
            }
            RegisteredBehaviour::VanillaPistonHead(head) => {
                head.on_neighbor_changed_fast(ctx, self, pos);
            }
            RegisteredBehaviour::VanillaRepeater(repeater) => {
                repeater.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaComparator(comparator) => {
                comparator.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaTorch(torch) => {
                torch.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaLamp(lamp) => {
                lamp.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::Dynamic(behaviour) => {
                behaviour.on_neighbor_changed(ctx, pos, from);
            }
            _ => {}
        }
    }

    #[inline]
    pub(crate) fn dispatch_neighbor(&self, state: StateId, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        let Some(entry) = self.entries[state.raw() as usize].as_ref() else {
            return;
        };
        match entry {
            RegisteredBehaviour::VanillaWire(wire) => {
                wire.on_neighbor_changed_vanilla(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaPiston(piston) => {
                piston.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaPistonHead(head) => {
                head.on_neighbor_changed_fast(ctx, self, pos);
            }
            RegisteredBehaviour::VanillaRepeater(repeater) => {
                repeater.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaComparator(comparator) => {
                comparator.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaTorch(torch) => {
                torch.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaLamp(lamp) => {
                lamp.on_neighbor_changed(ctx, pos, from);
            }
            RegisteredBehaviour::Dynamic(behaviour) => {
                behaviour.on_neighbor_changed(ctx, pos, from);
            }
            _ => {}
        }
    }

    #[inline]
    fn dispatch_shape(&self, state: StateId, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        let Some(entry) = self.entries[state.raw() as usize].as_ref() else {
            return;
        };
        match entry {
            RegisteredBehaviour::VanillaObserver(observer) => {
                observer.on_shape_update(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaWire(wire) => {
                wire.on_shape_update_vanilla(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaRepeater(repeater) => {
                repeater.on_shape_update(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaButton(button) => {
                button.on_shape_update(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaLever(lever) => {
                lever.on_shape_update(ctx, pos, from);
            }
            RegisteredBehaviour::VanillaPistonHead(head) => {
                head.on_shape_update(ctx, pos, from);
            }
            RegisteredBehaviour::Dynamic(behaviour) => {
                behaviour.on_shape_update(ctx, pos, from);
            }
            _ => {}
        }
    }

    #[inline]
    fn dispatch_active(
        &self,
        state: StateId,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        from: Dir,
        kind: UpdateKind,
    ) {
        match kind {
            UpdateKind::Neighbor => self.dispatch_neighbor(state, ctx, pos, from),
            UpdateKind::Shape => self.dispatch_shape(state, ctx, pos, from),
        }
    }

    #[inline]
    pub(crate) fn dispatch_on_placed(
        &self,
        state: StateId,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
    ) -> bool {
        let Some(entry) = self.entries.get(state.raw() as usize).and_then(Option::as_ref) else {
            return false;
        };
        match entry {
            RegisteredBehaviour::VanillaPiston(p) => p.on_placed(ctx, pos),
            RegisteredBehaviour::VanillaObserver(o) => {
                if o.powered {
                    o.on_placed(ctx, pos);
                }
            }
            RegisteredBehaviour::VanillaWire(w) => w.on_placed(ctx, pos),
            RegisteredBehaviour::VanillaRepeater(r) => r.on_placed(ctx, pos),
            RegisteredBehaviour::VanillaComparator(c) => c.on_placed(ctx, pos),
            RegisteredBehaviour::VanillaTorch(t) => t.on_placed(ctx, pos),
            RegisteredBehaviour::Dynamic(b) => b.on_placed(ctx, pos),
            RegisteredBehaviour::VanillaPistonHead(_)
            | RegisteredBehaviour::VanillaLamp(_)
            | RegisteredBehaviour::VanillaLever(_)
            | RegisteredBehaviour::VanillaButton(_)
            | RegisteredBehaviour::Inert(_) => {}
        }
        true
    }

    #[inline]
    pub(crate) fn dispatch_scheduled_tick(
        &self,
        state: StateId,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
    ) -> bool {
        let Some(entry) = self.entries.get(state.raw() as usize).and_then(Option::as_ref) else {
            return false;
        };
        match entry {
            RegisteredBehaviour::VanillaRepeater(r) => r.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::VanillaComparator(c) => c.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::VanillaTorch(t) => t.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::VanillaObserver(o) => o.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::VanillaLamp(l) => l.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::VanillaButton(b) => b.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::VanillaPiston(p) => p.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::VanillaWire(w) => w.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::Dynamic(b) => b.on_scheduled_tick(ctx, pos),
            RegisteredBehaviour::Inert(_)
            | RegisteredBehaviour::VanillaLever(_)
            | RegisteredBehaviour::VanillaPistonHead(_) => {}
        }
        true
    }

    #[inline]
    pub(crate) fn dispatch_block_event(
        &self,
        state: StateId,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        id: u8,
        param: u8,
    ) -> Option<bool> {
        let entry = self.entries.get(state.raw() as usize).and_then(Option::as_ref)?;
        Some(match entry {
            RegisteredBehaviour::VanillaPiston(p) => p.on_block_event(ctx, pos, id, param),
            RegisteredBehaviour::Dynamic(b) => b.on_block_event(ctx, pos, id, param),
            _ => false,
        })
    }

    #[inline]
    fn dispatch_update(
        &self,
        state: StateId,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        from: Dir,
        kind: UpdateKind,
    ) -> bool {
        let index = state.raw() as usize;
        let flags = self.flags.get(index).copied().unwrap_or(0);
        if flags == 0 {
            return false;
        }
        let skip = match kind {
            UpdateKind::Neighbor => flags & (FLAG_INERT | FLAG_NO_NEIGHBOR) != 0,
            UpdateKind::Shape => flags & (FLAG_INERT | FLAG_NO_SHAPE_UPDATE) != 0,
        };
        if skip {
            return true;
        }
        self.dispatch_active(state, ctx, pos, from, kind);
        true
    }

    /// The behaviour for `state`, if registered.
    #[inline]
    pub fn get(&self, state: StateId) -> Option<&dyn BlockBehaviour> {
        self.entries
            .get(state.raw() as usize)
            .and_then(Option::as_ref)
            .map(RegisteredBehaviour::as_behaviour)
    }

    /// Whether `state` has a behaviour.
    pub fn is_registered(&self, state: StateId) -> bool {
        self.get(state).is_some()
    }

    /// Record that `state` was encountered with no behaviour.
    pub fn note_unknown(&mut self, state: StateId) {
        if !self.is_registered(state) {
            self.unknown.insert(state);
        }
    }

    /// Record a missing runtime path, including a partially supported block.
    /// Ordinary registry scans still report only unregistered states.
    pub(crate) fn note_unsupported(&mut self, state: StateId) {
        self.unknown.insert(state);
    }

    /// Scan a world and record every unregistered state in it.
    ///
    /// Call this after loading a structure and before trusting any result. It is
    /// the difference between "this contraption simulated correctly" and "this
    /// contraption contained three components we do not implement".
    pub fn note_unknown_in(&mut self, world: &World) {
        let seen: Vec<StateId> = world
            .iter_non_air()
            .map(|(_, state)| state)
            .filter(|state| !self.is_registered(*state))
            .collect();
        for state in seen {
            self.unknown.insert(state);
        }
    }

    /// Every state encountered without a behaviour, ascending.
    pub fn unknown(&self) -> impl Iterator<Item = StateId> + '_ {
        self.unknown.iter().copied()
    }

    /// Whether anything unregistered has been encountered.
    pub fn has_unknown(&self) -> bool {
        !self.unknown.is_empty()
    }

    /// A human-readable report of unregistered states, or `None` if clean.
    ///
    /// Resolved through `states` so the message names blocks rather than
    /// integers — `minecraft:observer` is actionable, `StateId(37)` is not.
    pub fn unknown_report(&self, states: &StateRegistry) -> Option<String> {
        if self.unknown.is_empty() {
            return None;
        }
        let mut names: Vec<&str> = self
            .unknown
            .iter()
            .map(|state| states.descriptor(*state).unwrap_or("<unregistered state>"))
            .collect();
        names.sort_unstable();
        Some(format!(
            "{} block state(s) encountered missing or unsupported behaviour: {}",
            names.len(),
            names.join(", ")
        ))
    }

    /// How many states have behaviours.
    pub fn len(&self) -> usize {
        self.entries.iter().filter(|slot| slot.is_some()).count()
    }

    /// Whether only air is registered.
    pub fn is_empty(&self) -> bool {
        self.len() <= 1
    }
}

impl Default for BehaviourTable {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for BehaviourTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BehaviourTable")
            .field("registered", &self.len())
            .field("unknown", &self.unknown.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pos::Bounds;

    /// A block that emits a fixed power in every direction.
    struct Source(u8);
    impl BlockBehaviour for Source {
        fn redstone_power(&self, _world: &World, _pos: Pos, _dir: Dir) -> u8 {
            self.0
        }
        fn name(&self) -> &'static str {
            "source"
        }
    }

    #[test]
    fn typed_registration_is_explicit_replaceable_and_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<BehaviourTable>();
        eprintln!("dispatch table entry bytes: {} (dynamic baseline {})",
            std::mem::size_of::<Option<RegisteredBehaviour>>(),
            std::mem::size_of::<Option<Box<dyn BlockBehaviour>>>());
        let mut table = BehaviourTable::new();
        let id = StateId(7);
        table.note_unknown(id);
        table.register_vanilla_wire(id, crate::wire::Wire {
            power_level: 0,
            rules: std::sync::Arc::new(crate::vanilla::VanillaRules::default()),
        });
        assert!(!table.has_unknown());
        assert!(matches!(table.entries[id.raw() as usize], Some(RegisteredBehaviour::VanillaWire(_))));
        table.register(id, Box::new(Source(7)));
        assert!(matches!(table.entries[id.raw() as usize], Some(RegisteredBehaviour::Dynamic(_))));
        assert_eq!(table.get(id).unwrap().name(), "source");
        assert!(table.get(StateId(u16::MAX)).is_none());
    }

    #[test]
    fn air_is_registered_inert_from_the_start() {
        let table = BehaviourTable::new();
        assert!(table.is_registered(StateId::AIR));
        assert_eq!(table.get(StateId::AIR).unwrap().name(), "air");
        assert!(!table.has_unknown());
    }

    #[test]
    fn registration_and_lookup_round_trip() {
        let mut table = BehaviourTable::new();
        table.register(StateId(5), Box::new(Source(15)));
        let behaviour = table.get(StateId(5)).expect("registered");
        assert_eq!(behaviour.name(), "source");
        assert_eq!(
            behaviour.redstone_power(
                &World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(1, 1, 1))),
                Pos::new(0, 0, 0),
                Dir::Up
            ),
            15
        );
    }

    #[test]
    fn unregistered_states_are_recorded_not_silently_inert() {
        // The failure this project must never tolerate: an unimplemented block
        // simulating as nothing and yielding a plausible, wrong answer.
        let mut table = BehaviourTable::new();
        assert!(table.get(StateId(9)).is_none());
        table.note_unknown(StateId(9));
        assert!(table.has_unknown());
        assert_eq!(table.unknown().collect::<Vec<_>>(), vec![StateId(9)]);
    }

    #[test]
    fn registering_clears_a_previously_unknown_state() {
        let mut table = BehaviourTable::new();
        table.note_unknown(StateId(9));
        assert!(table.has_unknown());
        table.register(StateId(9), Box::new(Source(1)));
        assert!(!table.has_unknown(), "registering must resolve the gap");
    }

    #[test]
    fn scanning_a_world_finds_every_unimplemented_block() {
        let mut states = StateRegistry::new();
        let stone = states.intern("minecraft:stone").unwrap();
        let observer = states.intern("minecraft:observer[facing=up]").unwrap();

        let mut world = World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(7, 7, 7)));
        world.set(Pos::new(1, 1, 1), stone);
        world.set(Pos::new(2, 1, 1), observer);

        let mut table = BehaviourTable::new();
        table.register(stone, Box::new(Inert::new("stone")));
        table.note_unknown_in(&world);

        let report = table
            .unknown_report(&states)
            .expect("observer is unhandled");
        assert!(report.contains("minecraft:observer[facing=up]"), "{report}");
        assert!(!report.contains("minecraft:stone"), "{report}");
    }

    #[test]
    fn a_clean_table_reports_nothing() {
        let mut states = StateRegistry::new();
        let stone = states.intern("minecraft:stone").unwrap();
        let world = World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(3, 3, 3)));

        let mut table = BehaviourTable::new();
        table.register(stone, Box::new(Inert::new("stone")));
        table.note_unknown_in(&world);
        assert_eq!(table.unknown_report(&states), None);
    }

    #[test]
    fn unknown_report_names_blocks_not_integers() {
        // A report saying StateId(37) is not actionable; a name is.
        let mut states = StateRegistry::new();
        let piston = states
            .intern("minecraft:sticky_piston[facing=east]")
            .unwrap();
        let mut table = BehaviourTable::new();
        table.note_unknown(piston);
        let report = table.unknown_report(&states).unwrap();
        assert!(report.contains("minecraft:sticky_piston"), "{report}");
    }

    #[test]
    fn default_methods_mean_a_block_implements_only_what_it_does() {
        // Source implements only redstone_power; everything else must be a no-op
        // rather than a compile error or a panic.
        let source = Source(7);
        let mut world = World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(3, 3, 3)));
        let mut ticks = TickQueue::new();
        let mut events = EventQueue::new();
        let states = StateRegistry::new();
        let mut ctx = TickCtx {
            drain: None,
            behaviours: None,
            world: &mut world,
            ticks: &mut ticks,
            fluids: &mut TickQueue::new(),
            events: &mut events,
            states: &states,
            tick: 0,
            boundary: false,
            updates: &mut Vec::new(),
            moves: &mut Vec::new(),
            toggles: &mut Vec::new(),
            comparator_out: &mut Default::default(),
            inventories: &mut Default::default(),
            hopper_state: &mut Default::default(),
            commands: &Default::default(),
            command_powered: &mut Default::default(),
            tickers: &mut Default::default(),
            item_entities: &mut Default::default(),
            minecarts: Box::leak(Box::new(Vec::new())),
            conductors: &[],
            inv_log: None,
            log: None,
        };
        source.on_neighbor_changed(&mut ctx, Pos::new(0, 0, 0), Dir::Up);
        source.on_scheduled_tick(&mut ctx, Pos::new(0, 0, 0));
        assert!(!source.on_block_event(&mut ctx, Pos::new(0, 0, 0), 0, 0));
        assert!(ctx.ticks.is_empty() && ctx.events.is_empty());
    }

    #[test]
    fn ctx_schedule_and_event_helpers_reach_the_queues() {
        let mut world = World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(3, 3, 3)));
        let mut ticks = TickQueue::new();
        let mut events = EventQueue::new();
        let states = StateRegistry::new();
        let mut ctx = TickCtx {
            drain: None,
            behaviours: None,
            world: &mut world,
            ticks: &mut ticks,
            fluids: &mut TickQueue::new(),
            events: &mut events,
            states: &states,
            tick: 10,
            boundary: false,
            updates: &mut Vec::new(),
            moves: &mut Vec::new(),
            toggles: &mut Vec::new(),
            comparator_out: &mut Default::default(),
            inventories: &mut Default::default(),
            hopper_state: &mut Default::default(),
            commands: &Default::default(),
            command_powered: &mut Default::default(),
            tickers: &mut Default::default(),
            item_entities: &mut Default::default(),
            minecarts: Box::leak(Box::new(Vec::new())),
            conductors: &[],
            inv_log: None,
            log: None,
        };
        ctx.schedule(Pos::new(1, 1, 1), 2, TickPriority::High);
        ctx.queue_event(Pos::new(2, 2, 2), 1, 3);

        assert_eq!(ticks.next_due(), Some(12), "delay is relative to ctx.tick");
        assert_eq!(events.len(), 1);
    }
}
