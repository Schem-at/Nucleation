//! Torches, repeaters and comparators: the components that make redstone *timed*.
//!
//! Dust settles instantly (see [`crate::redstone`]). Everything that gives a
//! contraption its timing lives here, and the timing comes from two things —
//! **delay** and **tick priority**. Both are taken from Minecraft 26.2's own
//! compiled code, which ships unobfuscated; see `redstone_components.md` for the
//! full reading.
//!
//! # Verified delays
//!
//! | component | delay | source |
//! |---|---|---|
//! | repeater | `delay` property (1–4) **× 2** game ticks | `RepeaterBlock.getDelay` |
//! | comparator | 2 game ticks | `ComparatorBlock` |
//! | torch | [`TORCH_DELAY`] game ticks | `RedstoneTorchBlock` |
//!
//! # Verified priorities, and why they matter more than the delays
//!
//! `DiodeBlock.checkTickOnNeighbor` picks one of three:
//!
//! - [`TickPriority::ExtremelyHigh`] when `shouldPrioritize` holds — the block
//!   on the output side is a diode whose input or side faces this output.
//!   This includes a locking repeater feeding the side of another repeater.
//! - [`TickPriority::VeryHigh`] when the diode is currently powered, i.e. about to
//!   turn **off**.
//! - [`TickPriority::High`] otherwise, i.e. turning **on**.
//!
//! A redstone torch schedules with **no priority argument at all**, so it runs at
//! [`TickPriority::Normal`] — strictly after every diode in the same tick. That
//! difference is not cosmetic: it decides which component observes which, and it is
//! the kind of detail that makes a piston fire one tick early or late.
//!
//! # What is *not* verified here
//!
//! Comparator priming, repeater locking, and torch burnout are described in
//! `redstone_components.md` but deliberately **not** implemented, because they are
//! exactly the behaviours where a plausible reading goes subtly wrong. They need
//! traces first.

use crate::behaviour::{BlockBehaviour, TickCtx};
use crate::pos::{Dir, Pos};
use crate::schedule::TickPriority;
use crate::state::StateId;
use crate::world::{Working, World};

/// Game ticks between a redstone torch seeing a change and acting on it.
///
/// One "redstone tick". `RedstoneTorchBlock` schedules with the plain
/// `scheduleTick(pos, block, delay)` overload — no priority — so torches always run
/// at [`TickPriority::Normal`].
pub const TORCH_DELAY: u64 = 2;

/// How far back burnout detection looks, in game ticks.
///
/// `RedstoneTorchBlock.RECENT_TOGGLE_TIMER`, read as the literal `60L` in the
/// class's bytecode.
pub const TORCH_BURNOUT_WINDOW: u64 = 60;

/// Game ticks a burnt-out torch waits before it checks its support again.
///
/// `RedstoneTorchBlock.RESTART_DELAY`. The turn-off that burns the torch out queues this tick, and
/// while it is pending the usual two-tick updates cannot be queued: that is why the captured torch
/// below stays dark although its history drains within the window. A torch that switched itself
/// off has already queued an ordinary update by then, so it gets no restart and stays dark.
pub const TORCH_RESTART_DELAY: u64 = 160;

/// Turn-offs within [`TORCH_BURNOUT_WINDOW`] before a torch burns out.
///
/// `RedstoneTorchBlock.MAX_RECENT_TOGGLES`. javac inlines it, so it was captured
/// rather than read — and the capture corrected a mistake. Driving a torch with a
/// 4-tick square wave produced:
///
/// ```text
/// turn-OFF at ticks  3, 11, 19, 27, 35, 43, 51, 59   (8)
/// turn-ON  at ticks  7, 15, 23, 31, 39, 47, 55       (7)
/// then nothing, while the driving repeater kept toggling to tick 157
/// ```
///
/// Fifteen state changes but **eight burnouts**: only the transitions to *unlit*
/// count. An implementation counting every toggle stalls a torch at eight state
/// changes instead of fifteen — very nearly half the real budget, which would make
/// any torch-driven clock diverge from the game well before it should.
pub const MAX_RECENT_TOGGLES: usize = 8;

/// Game ticks a comparator takes to act. Fixed, unlike a repeater's.
pub const COMPARATOR_DELAY: u64 = 2;

/// Game ticks per unit of a repeater's `delay` property.
///
/// The property counts *redstone* ticks (1–4); the scheduler counts game ticks.
/// Forgetting this factor is a silent doubling or halving of every repeater in a
/// build.
pub const REPEATER_TICKS_PER_DELAY: u64 = 2;

/// Which way a diode's signal flows.
///
/// Determined empirically from a captured trace rather than assumed: a repeater
/// with `facing=east` and a redstone block to its **east** scheduled a tick, while
/// `facing=west` with the same block did not. So the input side is the side the
/// block's `facing` names.
///
/// This is recorded here because it is easy to get backwards, and backwards means
/// every diode in a build reads the wrong neighbour.
pub const INPUT_IS_FACING_SIDE: bool = true;

/// A powered/unpowered pair of states for one block configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatePair {
    /// The state when unpowered.
    pub off: StateId,
    /// The state when powered.
    pub on: StateId,
}

impl StatePair {
    /// The state for a given powered flag.
    pub fn get(&self, powered: bool) -> StateId {
        if powered {
            self.on
        } else {
            self.off
        }
    }
}

/// Reads whether a position is emitting a redstone signal.
///
/// Supplied by the caller so this module stays independent of any particular
/// power model — the same reasoning that keeps [`crate::state::StateRegistry`] free
/// of Minecraft's block list.
pub trait PowerSource: Send + Sync {
    /// Whether the block at `pos` holds a lever or button on its `face`
    /// (`isFaceSturdy`).
    fn holds_attachment(&self, ctx: &TickCtx<'_>, pos: Pos, _face: Dir) -> bool {
        ctx.world.get(pos) != StateId::AIR
    }

    /// `LeavesBlock.getDistanceAt`: 0 for a log, a leaf's own `distance`, and
    /// 7 for everything else — the "too far to matter" value.
    fn leaf_distance(&self, _world: &World, _pos: Pos) -> u8 {
        7
    }

    /// Whether a piston at `pos` facing `facing` is powered (direct + QC).
    ///
    /// Concrete rule tables may override this to fuse interior neighbour reads.
    fn piston_is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        facing: Dir,
    ) -> bool {
        let has_signal = |base: Pos, skip: Dir| {
            crate::pos::ALL_DIRS
                .into_iter()
                .filter(|&dir| dir != skip)
                .any(|dir| self.is_powered(world, outs, base.offset(dir), dir.opposite()))
        };
        has_signal(pos, facing) || has_signal(pos.offset(Dir::Up), Dir::Down)
    }

    /// Whether any of the six neighbours of `pos` emits a signal into `pos`
    /// (`Level.hasNeighborSignal`).
    ///
    /// Concrete rule tables may override this with a fused memoized two-stage
    /// scan over a single interior reader.
    fn has_neighbor_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
    ) -> bool {
        crate::pos::ALL_DIRS
            .into_iter()
            .any(|dir| self.is_powered(world, outs, pos.offset(dir), dir.opposite()))
    }

    /// Whether `pos` currently emits a signal toward `toward`.
    ///
    /// `outs` carries the comparator block-entity outputs, because a
    /// comparator's emission is its *stored* strength, not its block state.
    fn is_powered(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> bool;

    /// The analog (comparator-readable) signal of the block at `pos`, if it has
    /// one — a container's fullness, principally. `None` means the block has no
    /// analog output at all, which is different from an empty container's
    /// `Some(0)`.
    fn analog_signal(
        &self,
        _world: &World,
        _inventories: &crate::inventory::InventoryMap,
        _carts: &[crate::minecart::MinecartState],
        _pos: Pos,
    ) -> Option<u8> {
        None
    }

    /// Whether the block at `pos` conducts strong power — also the block a
    /// comparator can read a container *through*.
    fn is_conductor(&self, _world: &World, _pos: Pos) -> bool {
        false
    }

    /// The slot count of the container block at `pos`, if it is one.
    fn container_slots_at(&self, _world: &World, _pos: Pos) -> Option<u32> {
        None
    }

    /// The container at `pos` as ordered `(position, slots)` segments: two
    /// for a double-chest half — vanilla's `CompoundContainer` order, RIGHT
    /// half first (`ChestBlock.getBlockType`: RIGHT is FIRST) — one for any
    /// other container, `None` for a non-container. Hoppers, droppers and
    /// comparators walk segments so a double chest reads and fills as the
    /// single 54-slot container it is in game.
    fn container_segments(&self, world: &World, pos: Pos) -> Option<Vec<(Pos, u32)>> {
        self.container_slots_at(world, pos)
            .map(|slots| vec![(pos, slots)])
    }

    /// Zero-allocation variant of [`Self::container_segments`] returning up to
    /// two segments on the stack.
    fn container_segments_fast(&self, world: &World, pos: Pos) -> Option<([(Pos, u32); 2], usize)> {
        let segs = self.container_segments(world, pos)?;
        let len = segs.len().min(2);
        if len == 0 {
            return None;
        }
        let mut out = [(pos, 0); 2];
        out[..len].copy_from_slice(&segs[..len]);
        Some((out, len))
    }

    /// Whether the block at `pos` is a hopper — the destination-cooldown rule
    /// applies only to hoppers.
    fn hopper_at(&self, _world: &World, _pos: Pos) -> bool {
        false
    }

    /// Whether the block at `pos` is a crafter — crafters spread inserted items
    /// evenly across enabled slots (`CrafterBlockEntity.canPlaceItem`).
    fn crafter_at(&self, _world: &World, _pos: Pos) -> bool {
        false
    }

    /// Composter fill level (`0..=8`) if `pos` holds a `minecraft:composter`.
    fn composter_level(&self, _world: &World, _pos: Pos) -> Option<u8> {
        None
    }

    /// Whether the block at `pos` offers the sturdy top face a rail's
    /// `canSurvive` wants. Defaults to `false`: a rule set that never
    /// registers rails never asks.
    fn rail_support_at(&self, _ctx: &TickCtx<'_>, _pos: Pos) -> bool {
        false
    }

    /// Fast lookup for a powered/activator rail state's `(shape, powered)` when
    /// it matches `block` (`"minecraft:powered_rail"` or
    /// `"minecraft:activator_rail"`). Returns `None` to fall back to
    /// descriptor parsing when unimplemented.
    fn powered_rail_at(
        &self,
        _world: &World,
        _pos: Pos,
        _block: &str,
    ) -> Option<Option<(crate::minecart::RailShape, bool)>> {
        None
    }

    /// The shape of the rail at `pos`, and whether it is a kind that cannot
    /// curve. `None` for anything else.
    fn rail_shape(&self, _world: &World, _pos: Pos) -> Option<(crate::minecart::RailShape, bool)> {
        None
    }

    /// Whether the block at `pos` is a detector rail.
    fn is_detector_rail(&self, _world: &World, _pos: Pos) -> bool {
        false
    }

    /// Dense per-StateId powered/activator rail table `(is_activator, shape, powered)`
    /// for zero-overhead flat-index rail-chain traversal.
    #[allow(clippy::type_complexity)]
    fn powered_rail_table(&self) -> Option<&[Option<(bool, crate::minecart::RailShape, bool)>]> {
        None
    }

    /// An item's max stack size — 64 unless the rules know better. Hopper
    /// merges and comparator fullness both depend on it (shears stop at 1).
    fn max_stack_of(&self, _id: &str) -> u8 {
        64
    }

    /// Whether the block at `pos` is a full collision cube — what blocks a
    /// hopper's suction from above.
    fn is_solid_at(&self, _world: &World, _pos: Pos) -> bool {
        false
    }

    /// Whether the block at `pos` is a diode, for repeater-priority purposes.
    fn is_diode(&self, world: &World, pos: Pos) -> bool;

    /// Which way the diode at `pos` faces, if it is one.
    fn diode_facing(&self, world: &World, pos: Pos) -> Option<Dir>;

    /// The signal strength `pos` emits toward `toward`, 0-15.
    ///
    /// Defaults to the boolean answer widened to full strength, so a power model
    /// that only cares about on/off need not implement it. Comparators are the one
    /// component whose output genuinely depends on the *level*.
    fn signal_strength(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        if self.is_powered(world, outs, pos, toward) {
            15
        } else {
            0
        }
    }

    /// A comparator's side input (`SignalGetter.getControlInputSignal`).
    /// Unlike ordinary power, this does not pass through solid conductors.
    /// Implementations with directional emitters must read their direct signal;
    /// dust contributes its stored level regardless of its connections.
    /// Simple power models default to their ordinary signal reading.
    fn control_input_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
        toward: Dir,
    ) -> u8 {
        self.signal_strength(world, outs, pos, toward)
    }
}

/// How a comparator combines its rear and side inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparatorMode {
    /// Output the rear signal, unless a side beats it, in which case nothing.
    Compare,
    /// Output the rear signal reduced by the strongest side.
    Subtract,
}

impl ComparatorMode {
    /// The output strength for a given rear and side signal.
    ///
    /// Every case below was captured from the real game rather than taken from
    /// documentation:
    ///
    /// ```text
    /// subtract  rear 15, side  0  -> 15   (dust beyond read 15 then 14)
    /// subtract  rear 15, side 14  ->  1
    /// compare   rear 15, side 14  -> 15   (side loses, passes through)
    /// compare   rear 13, side 14  ->  0   (side wins, comparator unpowered)
    /// ```
    pub fn output(self, rear: u8, side: u8) -> u8 {
        match self {
            ComparatorMode::Compare => {
                if side > rear {
                    0
                } else {
                    rear
                }
            }
            ComparatorMode::Subtract => rear.saturating_sub(side),
        }
    }
}

/// Shared scheduling logic for repeaters and comparators.
///
/// Mirrors `DiodeBlock.checkTickOnNeighbor`: decide whether the output should
/// change, and if so schedule at the priority the game would choose.
#[inline]
fn schedule_diode<P: PowerSource>(
    ctx: &mut TickCtx<'_>,
    power: &P,
    pos: Pos,
    facing: Dir,
    powered: bool,
    delay: u64,
) {
    let input_side = if INPUT_IS_FACING_SIDE {
        facing
    } else {
        facing.opposite()
    };
    let input = power.is_powered(
        ctx.world,
        ctx.comparator_out,
        pos.offset(input_side),
        input_side.opposite(),
    );

    if input == powered {
        return;
    }

    // The game refuses to double-schedule a position that already has a tick
    // pending. Skipping this check silently doubles every delay.
    if ctx.ticks.will_tick_this_tick(pos) {
        return;
    }

    let priority = if should_prioritize(ctx.world, power, pos, facing) {
        TickPriority::ExtremelyHigh
    } else if powered {
        // Turning off outranks turning on.
        TickPriority::VeryHigh
    } else {
        TickPriority::High
    };

    ctx.schedule(pos, delay, priority);
}

/// The two horizontal directions perpendicular to `facing`.
///
/// Locking is checked on these, and only these — a diode above or below cannot
/// lock a repeater.
fn perpendicular(facing: Dir) -> [Dir; 2] {
    match facing {
        Dir::North | Dir::South => [Dir::East, Dir::West],
        Dir::East | Dir::West => [Dir::North, Dir::South],
        // A vertical facing is not a valid diode orientation; return the horizontal
        // pair that cannot match rather than panicking mid-tick.
        Dir::Up | Dir::Down => [Dir::North, Dir::South],
    }
}

/// A diode feeding another diode's input or side gets priority. FACING
/// points toward the input. Two outputs pointing at each other do not qualify.
#[inline]
fn should_prioritize<P: PowerSource>(world: &World, power: &P, pos: Pos, facing: Dir) -> bool {
    let output = facing.opposite();
    power
        .diode_facing(world, pos.offset(output))
        .is_some_and(|other| other != output)
}

/// A redstone repeater.
///
/// One instance is registered per distinct block state, so it knows its own facing,
/// delay and powered flag without needing to parse a descriptor at tick time.
pub struct Repeater<P: PowerSource> {
    /// The `facing` property.
    pub facing: Dir,
    /// The `delay` property, 1–4 in redstone ticks.
    pub delay: u8,
    /// Whether this state is the powered one.
    pub powered: bool,
    /// The powered/unpowered states for this facing and delay.
    pub states: StatePair,
    /// The state a player right-click cycles this one into (`delay`: 1 -> 2 -> 3 -> 4 -> 1).
    pub cycled: Option<StateId>,
    /// This state with `locked` flipped, when it is interned.
    ///
    /// `RepeaterBlock.updateShape` recomputes `LOCKED` on every horizontal
    /// shape update perpendicular to `FACING`, so the property is *derived*,
    /// not authored — a community build saved mid-cycle carries whatever
    /// value it had, and vanilla corrects it the moment it is placed.
    pub locked_twin: Option<StateId>,
    /// Whether this state is the locked one.
    pub locked: bool,
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> Repeater<P> {
    /// Whether the repeater at `pos` is locked by a diode powering it from the side.
    ///
    /// `DiodeBlock.isLocked`: a repeater fed from either side by a *powered* diode
    /// ignores its input entirely — `checkTickOnNeighbor` returns early, so a locked
    /// repeater schedules nothing and holds whatever output it had.
    pub fn locked_at(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
    ) -> bool {
        for side in perpendicular(self.facing) {
            let neighbour = pos.offset(side);
            if self.power.is_diode(world, neighbour)
                && self
                    .power
                    .is_powered(world, outs, neighbour, side.opposite())
            {
                return true;
            }
        }
        false
    }
    /// `DiodeBlock.updateNeighborsInFront`: the block this diode outputs into,
    /// then that block's neighbours except back toward the diode.
    fn update_neighbours_in_front(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let target = pos.offset(self.facing.opposite());
        ctx.notify(target, self.facing);
        ctx.update_neighbors_except(target, self.facing);
    }

    /// A repeater writes with flag 2, but its onPlace callback notifies the
    /// output *inside* the write, before Level runs the shape pass. On the
    /// 1.20.4 server a watcher of the lamp fed by the output schedules before
    /// the watcher directly under the repeater, even on the same tick.
    fn set_powered(&self, ctx: &mut TickCtx<'_>, pos: Pos, powered: bool) {
        ctx.set_quiet(pos, self.states.get(powered));
        self.update_neighbours_in_front(ctx, pos);
        ctx.drain();
        ctx.update_neighbour_shapes_and_drain(pos);
    }

    /// Delay in game ticks.
    pub fn delay_ticks(&self) -> u64 {
        u64::from(self.delay) * REPEATER_TICKS_PER_DELAY
    }
}

impl<P: PowerSource> BlockBehaviour for Repeater<P> {
    /// `DiodeBlock.onPlace` runs `updateNeighborsInFront`: a diode written
    /// into the world tells the block it points at, and that block's other
    /// neighbours, straight away. Under `knownShape` placement — where no
    /// update passes run — this is the only way a build's diodes reach each
    /// other at all.
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let target = pos.offset(self.facing.opposite());
        ctx.notify(target, self.facing);
        ctx.update_neighbors_except(target, self.facing);
    }

    /// `DiodeBlock.affectNeighborsAfterRemoval`: the same announcement.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.on_placed(ctx, pos);
    }

    /// `RepeaterBlock.updateShape`: a horizontal shape update perpendicular to
    /// `FACING` recomputes `LOCKED`.
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if matches!(from, Dir::Up | Dir::Down)
            || from == self.facing
            || from == self.facing.opposite()
        {
            return;
        }
        let Some(twin) = self.locked_twin else { return };
        if self.locked_at(ctx.world, ctx.comparator_out, pos) != self.locked {
            // A shape update writes the state without notifying neighbours.
            ctx.set_quiet(pos, twin);
        }
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        if !crate::diagnostics::tracing() && ctx.ticks.is_pending_or_running(pos) {
            return;
        }
        // A locked repeater schedules nothing: the game returns early before
        // checkTickOnNeighbor ever considers the input.
        if self.locked_at(ctx.world, ctx.comparator_out, pos) {
            return;
        }
        let delay = self.delay_ticks();
        schedule_diode(ctx, &self.power, pos, self.facing, self.powered, delay);
    }

    /// `DiodeBlock.tick`, whose whole body sits under `if (!isLocked(...))`.
    ///
    /// A repeater that is locked when its tick lands does nothing *and does
    /// not reschedule* — it keeps its output until something unlocks it and
    /// notifies it afresh. That is why a build placed with a lit comparator
    /// beside a repeater holds its output for one more cycle: the tick fires
    /// into a locked repeater and is simply dropped.
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.locked_at(ctx.world, ctx.comparator_out, pos) {
            return;
        }
        let input_side = if INPUT_IS_FACING_SIDE {
            self.facing
        } else {
            self.facing.opposite()
        };
        let should_turn_on = self.power.is_powered(
            ctx.world,
            ctx.comparator_out,
            pos.offset(input_side),
            input_side.opposite(),
        );
        // `DiodeBlock.tick` writes with flag **2** — no neighbour updates — and
        // the notification comes from `onPlace`, which runs on every write and
        // carries no block-changed guard: `updateNeighborsInFront`, reaching
        // the block this diode outputs into *and that block's neighbours*.
        //
        // Writing with flag 3 instead notifies only the diode's own six, which
        // stops one block short: a repeater feeding a solid block never tells
        // the dust on the far side of it, and that dust stays dark.
        if self.powered && !should_turn_on {
            self.set_powered(ctx, pos, false);
        } else if !self.powered {
            // Turning on always happens; if the input has already gone away the
            // repeater books its own turn-off, which is what stretches a pulse
            // shorter than the delay out to the full delay.
            self.set_powered(ctx, pos, true);
            if !should_turn_on {
                ctx.schedule(
                    pos,
                    self.delay_ticks(),
                    crate::schedule::TickPriority::VeryHigh,
                );
            }
        }
    }

    /// `RepeaterBlock.useWithoutItem`: cycle `delay` (`1 -> 2 -> 3 -> 4 -> 1`)
    /// with flag 3 (`UPDATE_ALL`), so adjacent observers and neighbours see it.
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if let Some(next) = self.cycled {
            ctx.set(pos, next);
        }
    }

    fn redstone_power(&self, _world: &World, _pos: Pos, dir: Dir) -> u8 {
        // A repeater emits only from its output side, at full strength.
        let output = if INPUT_IS_FACING_SIDE {
            self.facing.opposite()
        } else {
            self.facing
        };
        if self.powered && dir == output {
            15
        } else {
            0
        }
    }

    fn name(&self) -> &'static str {
        "repeater"
    }
}

/// A redstone torch.
///
/// Inverts the block it is attached to, after [`TORCH_DELAY`] game ticks, and always
/// at [`TickPriority::Normal`] — torches schedule without a priority argument, so
/// they run strictly after every diode in the same tick.
pub struct Torch<P: PowerSource> {
    /// The direction of the block this torch is attached to.
    pub attached: Dir,
    /// Whether this state is lit.
    pub lit: bool,
    /// Lit/unlit states.
    pub states: StatePair,
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> BlockBehaviour for Torch<P> {
    /// `RedstoneTorchBlock.onPlace` → `notifyNeighbors`: an `updateNeighborsAt`
    /// centred on each of the torch's six neighbours.
    ///
    /// That reaches two blocks out, the same shape as dust's `onPlace`, and it
    /// is most of what happens during a `knownShape` placement — where no
    /// update pass runs at all, so a torch that never announced itself leaves
    /// every neighbouring torch and piston unscheduled. Which torches are
    /// pending after placement decides which pistons fire on the first tick.
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        for dir in crate::pos::JAVA_DIRECTIONS {
            ctx.update_neighbors_at(pos.offset(dir));
        }
    }

    /// `RedstoneTorchBlock.affectNeighborsAfterRemoval`: the same two-step
    /// notify, for whatever the torch was powering through a block.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.on_placed(ctx, pos);
    }

    /// `RedstoneTorchBlock.onPlace` carries no `!oldState.is(block)` guard, so
    /// it runs again every time the torch merely toggles `lit` — and it is the
    /// *two-step* notify, not the six-neighbour one the write itself does.
    ///
    /// That reach is the point. A torch strongly powers the block above it, and
    /// a piston resting against *that* block is two steps away: it hears
    /// nothing from the write, and everything from this.
    fn on_state_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        for dir in crate::pos::JAVA_DIRECTIONS {
            ctx.update_neighbors_at(pos.offset(dir));
        }
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        if !crate::diagnostics::tracing() && ctx.ticks.is_pending_or_running(pos) {
            return;
        }
        let support = pos.offset(self.attached);
        let powered = self.power.is_powered(
            ctx.world,
            ctx.comparator_out,
            support,
            self.attached.opposite(),
        );
        // A torch is lit exactly when its support is *not* powered.
        let pending = ctx.ticks.will_tick_this_tick(pos);
        // `MC_TICK_TRACE_NOTIFY` covers torches too: whether a torch schedules
        // depends on the world *at the instant it is notified*, which during a
        // placement cascade is not the world anyone can see afterwards.
        if let Some(filter) = crate::diagnostics::var_os("MC_TICK_TRACE_NOTIFY") {
            let key = format!("{},{},{}", pos.x, pos.y, pos.z);
            if filter
                .to_string_lossy()
                .split(';')
                .any(|want| want.trim() == key)
            {
                eprintln!(
                    "        torch ({key}) lit={} powered={powered} pending={pending} support {:?}",
                    self.lit,
                    (support.x, support.y, support.z)
                );
            }
        }
        if self.lit == powered && !pending {
            ctx.schedule(pos, TORCH_DELAY, TickPriority::Normal);
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let support = pos.offset(self.attached);
        let powered = self.power.is_powered(
            ctx.world,
            ctx.comparator_out,
            support,
            self.attached.opposite(),
        );
        if self.lit != powered {
            return;
        }
        // Burnout: a torch driven too hard stops responding. Without this a
        // torch-based clock would run forever in simulation and stall in the game,
        // which is the sort of divergence that invalidates a whole timing result.
        if !powered && ctx.recent_toggles(pos, TORCH_BURNOUT_WINDOW) >= MAX_RECENT_TOGGLES {
            return;
        }
        // Only turning *off* counts toward burnout — confirmed by capture. The
        // torch is lit exactly when its support is unpowered, so `powered` here
        // means it is about to go dark.
        if powered {
            ctx.record_toggle(pos);
        }
        ctx.set(pos, self.states.get(!powered));
        if powered && ctx.recent_toggles(pos, TORCH_BURNOUT_WINDOW) >= MAX_RECENT_TOGGLES {
            ctx.schedule(pos, TORCH_RESTART_DELAY, TickPriority::Normal);
        }
    }

    fn redstone_power(&self, _world: &World, _pos: Pos, dir: Dir) -> u8 {
        // A lit torch powers every side except the one it is attached to.
        if self.lit && dir != self.attached {
            15
        } else {
            0
        }
    }

    fn name(&self) -> &'static str {
        "redstone_torch"
    }
}

/// A redstone comparator.
///
/// Shares `DiodeBlock`'s scheduling with a fixed [`COMPARATOR_DELAY`]. Comparison
/// and subtraction modes, container reading, and priming are **not** implemented —
/// see the module docs.
pub struct Comparator<P: PowerSource> {
    /// The `facing` property.
    pub facing: Dir,
    /// Whether this state is powered.
    pub powered: bool,
    /// Compare or subtract.
    pub mode: ComparatorMode,
    /// Powered/unpowered states.
    pub states: StatePair,
    /// The same pair in the other mode, which a click turns this one into.
    pub toggled: Option<StatePair>,
    /// How power is read.
    pub power: P,
}

impl ComparatorMode {
    /// The mode a click switches to.
    fn other(self) -> Self {
        match self {
            Self::Compare => Self::Subtract,
            Self::Subtract => Self::Compare,
        }
    }
}

impl<P: PowerSource> Comparator<P> {
    /// The side this comparator reads its main input from.
    fn input_side(&self) -> Dir {
        if INPUT_IS_FACING_SIDE {
            self.facing
        } else {
            self.facing.opposite()
        }
    }

    /// The strength this comparator should be emitting.
    ///
    /// Rear input comes from [`Comparator::input_side`]; side inputs from the two
    /// horizontal directions perpendicular to it, matching the game's use of the
    /// same perpendicular pair that governs repeater locking.
    ///
    /// The container path is `ComparatorBlock.getInputSignal`, from bytecode: a
    /// block with an analog signal directly behind **overrides** the rear
    /// redstone reading; failing that, when the rear reading is below 15 and
    /// the block behind is a conductor, the comparator reads a container one
    /// block further back *through* it.
    pub fn output_strength(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        inventories: &crate::inventory::InventoryMap,
        carts: &[crate::minecart::MinecartState],
        pos: Pos,
    ) -> u8 {
        self.output_in(self.mode, world, outs, inventories, carts, pos)
    }

    fn output_in(
        &self,
        mode: ComparatorMode,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        inventories: &crate::inventory::InventoryMap,
        carts: &[crate::minecart::MinecartState],
        pos: Pos,
    ) -> u8 {
        let back = self.input_side();
        let rear_pos = pos.offset(back);
        let rear = if crate::diagnostics::debug_comparator_enabled() {
            let redstone = self
                .power
                .signal_strength(world, outs, rear_pos, back.opposite());
            let mut r = redstone;
            let analog_direct = self
                .power
                .analog_signal(world, inventories, carts, rear_pos);
            if let Some(analog) = analog_direct {
                r = analog;
            } else if r < 15 && self.power.is_conductor(world, rear_pos) {
                let behind = rear_pos.offset(back);
                let container_sig = self
                    .power
                    .analog_signal(world, inventories, carts, behind);
                let frame_sig = world.item_frame_signal(behind, back);
                if let Some(analog) = match (container_sig, frame_sig) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                } {
                    r = analog;
                }
            }
            eprintln!(
                "[cmp] at {pos:?} rear_pos {rear_pos:?} redstone {redstone} analog {analog_direct:?} rear {r}"
            );
            r
        } else if let Some(analog) =
            self.power.analog_signal(world, inventories, carts, rear_pos)
        {
            // Direct analog container overrides rear redstone — skip signal_strength!
            analog
        } else {
            let mut r = self
                .power
                .signal_strength(world, outs, rear_pos, back.opposite());
            if r < 15 && self.power.is_conductor(world, rear_pos) {
                let behind = rear_pos.offset(back);
                let container_sig = self
                    .power
                    .analog_signal(world, inventories, carts, behind);
                let frame_sig = world.item_frame_signal(behind, back);
                if let Some(analog) = match (container_sig, frame_sig) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                } {
                    r = analog;
                }
            }
            r
        };
        if rear == 0 {
            return 0;
        }
        let [d0, d1] = perpendicular(back);
        let s0 = self
            .power
            .control_input_signal(world, outs, pos.offset(d0), d0.opposite());
        match mode {
            ComparatorMode::Compare => {
                if s0 > rear {
                    return 0;
                }
            }
            ComparatorMode::Subtract => {
                if s0 >= rear {
                    return 0;
                }
            }
        }
        let s1 = self
            .power
            .control_input_signal(world, outs, pos.offset(d1), d1.opposite());
        mode.output(rear, s0.max(s1))
    }

    /// `ComparatorBlock.refreshOutputState`.
    ///
    /// The subtle part is what counts as "something happened": vanilla acts
    /// when the **stored strength** changes (or the mode is `compare`), not
    /// only when the `powered` flag flips — and it acts by writing the state
    /// silently (flag 2) and then calling `updateNeighborsInFront` itself.
    ///
    /// A comparator placed `powered=true` with a fresh block entity holding 0
    /// hits exactly that case: it recomputes to its real strength, the flag
    /// never moves, and only the explicit front update tells the dust. Without
    /// it a whole branch of the 4x4 vault door stayed dark, its pistons never
    /// fired, and the opposed pistons on the door's other side won a race they
    /// lose in the real game.
    fn refresh_output(
        &self,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        mode: ComparatorMode,
        states: StatePair,
    ) {
        let output = self.output_in(
            mode,
            ctx.world,
            ctx.comparator_out,
            ctx.inventories,
            ctx.minecarts,
            pos,
        );
        let stored = ctx.stored_comparator_output(pos);
        ctx.store_comparator_output(pos, output);
        if stored == output && mode != ComparatorMode::Compare {
            return;
        }
        let should_be_on = output > 0;
        if should_be_on != self.powered {
            if ctx.item_entities.data_version == Some(3953) {
                // DiodeBlock.onPlace runs inside the flag-2 setBlock.
                // Its front updates reach downstream observers before
                // watchers of this comparator react to the shape change.
                ctx.set_quiet(pos, states.get(should_be_on));
                self.on_placed(ctx, pos);
                ctx.drain();
                ctx.update_neighbour_shapes_and_drain(pos);
            } else {
                ctx.set_shape_only(pos, states.get(should_be_on));
            }
        }
        // updateNeighborsInFront: the block this comparator outputs into, then
        // that block's neighbours except back toward us.
        let target = pos.offset(self.input_side().opposite());
        ctx.notify(target, self.input_side());
        ctx.update_neighbors_except(target, self.input_side());
    }
}

impl<P: PowerSource> BlockBehaviour for Comparator<P> {
    /// `DiodeBlock.onPlace`: see [`Repeater::on_placed`].
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let target = pos.offset(self.input_side().opposite());
        ctx.notify(target, self.input_side());
        ctx.update_neighbors_except(target, self.input_side());
    }

    /// `DiodeBlock.affectNeighborsAfterRemoval`: the same announcement.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.on_placed(ctx, pos);
    }

    /// `ComparatorBlock.checkTickOnNeighbor` — and the source of comparator priming.
    ///
    /// A comparator differs from a repeater in two ways, both read from the class:
    ///
    /// 1. It schedules when its **output strength** changes, not only when its
    ///    powered flag would. The comparison is against a value held in a
    ///    `ComparatorBlockEntity`, because the block state cannot express "on at
    ///    strength 9". A comparator can therefore sit with a pending tick caused
    ///    purely by a strength change — *primed* — and resolve later alongside
    ///    components that never saw a change at all.
    /// 2. Driving the side or input of a diode gives it `HIGH` priority.
    ///    Otherwise it uses `NORMAL`. A prioritized comparator can tie a
    ///    repeater switching on, and loses to one switching off.
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        if (!crate::diagnostics::tracing() && ctx.ticks.is_pending(pos))
            || ctx.ticks.will_tick_this_tick(pos)
        {
            return;
        }
        let output = self.output_strength(
            ctx.world,
            ctx.comparator_out,
            ctx.inventories,
            ctx.minecarts,
            pos,
        );
        let stored = ctx.stored_comparator_output(pos);
        let should_be_on = output > 0;

        if output == stored && should_be_on == self.powered {
            return;
        }

        let priority = if should_prioritize(ctx.world, &self.power, pos, self.facing) {
            TickPriority::High
        } else {
            TickPriority::Normal
        };
        ctx.schedule(pos, COMPARATOR_DELAY, priority);
    }

    /// `ComparatorBlock.tick`.
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.refresh_output(ctx, pos, self.mode, self.states);
    }

    /// `ComparatorBlock.useWithoutItem`: the other mode, quietly, and what that
    /// makes of the inputs at once.
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if let Some(toggled) = self.toggled {
            ctx.set_shape_only(pos, toggled.get(self.powered));
            self.refresh_output(ctx, pos, self.mode.other(), toggled);
        }
    }

    fn redstone_power(&self, world: &World, pos: Pos, dir: Dir) -> u8 {
        let output = self.input_side().opposite();
        if dir == output {
            // No inventory view reaches this trait method, so a container-fed
            // comparator's *strength* is not visible here — only its powered
            // block state is. Nothing consumes analog strength through this
            // path yet (dust is not integrated); revisit when it is.
            self.output_strength(world, &Default::default(), &Default::default(), &[], pos)
        } else {
            0
        }
    }

    fn name(&self) -> &'static str {
        "comparator"
    }
}

/// (Comparator strength, song length in seconds) from Java 1.20.2 Items
/// and 1.21 through 1.21.6's built-in jukebox_song registry.
pub(crate) fn jukebox_song(item: &str) -> Option<(u8, u32)> {
    let id = item.strip_prefix("minecraft:").unwrap_or(item);
    Some(match id.strip_prefix("music_disc_")? {
        "13" => (1, 178),
        "cat" => (2, 185),
        "blocks" => (3, 345),
        "chirp" => (4, 185),
        "far" => (5, 174),
        "mall" => (6, 197),
        "mellohi" => (7, 96),
        "stal" => (8, 150),
        "strad" => (9, 188),
        "ward" => (10, 251),
        "11" => (11, 71),
        "wait" => (12, 238),
        "pigstep" => (13, 149),
        "otherside" => (14, 195),
        "relic" => (14, 218),
        "5" => (15, 178),
        "creator" => (12, 176),
        "creator_music_box" => (11, 73),
        "precipice" => (13, 299),
        "tears" => (10, 175),
        _ => return None,
    })
}

/// Already-linked heart in a world with a fixed visible moon. Spawning and
/// daylight transitions require a player or game clock and refuse on load.
pub(crate) struct CreakingHeart;

impl BlockBehaviour for CreakingHeart {
    fn on_block_entity_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let Some((id, signal)) = ctx.world.creaking_hearts.get_mut(&pos) else {
            ctx.item_entities.refusal.get_or_insert_with(|| format!("unbound creaking heart at {pos:?}"));
            return;
        };
        let Some(body) = ctx.item_entities.others.iter().find(|body| body.id == *id) else {
            ctx.item_entities.refusal.get_or_insert_with(|| format!("missing creaking rider at heart {pos:?}"));
            return;
        };
        // CreakingHeartBlockEntity.distanceToCreaking uses feet to
        // Vec3.atBottomCenterOf(heart), including any temporary piston shove.
        let dx = (body.min[0] + body.max[0]) * 0.5 - (f64::from(pos.x) + 0.5);
        let dy = body.min[1] - f64::from(pos.y);
        let dz = (body.min[2] + body.max[2]) * 0.5 - (f64::from(pos.z) + 0.5);
        let distance = (dx * dx + dy * dy + dz * dz).sqrt();
        if !distance.is_finite() || distance > 34.0 {
            ctx.item_entities.refusal.get_or_insert_with(|| format!("creaking at heart {pos:?} can despawn beyond 34 blocks"));
            return;
        }
        let next = 15 - (distance.min(32.0) / 32.0 * 15.0).floor() as u8;
        if *signal == next {
            return;
        }
        *signal = next;
        ctx.poke_comparators(pos);
    }

    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.world.creaking_hearts.remove(&pos);
        ctx.item_entities.refusal.get_or_insert_with(|| format!("removing a linked creaking heart at {pos:?}"));
    }

    fn ticks_as_block_entity(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "creaking_heart"
    }
}

pub(crate) struct Jukebox;

impl Jukebox {
    fn is_at(ctx: &TickCtx<'_>, pos: Pos) -> bool {
        ctx.states
            .descriptor(ctx.world.get(pos))
            .is_some_and(|s| s.split('[').next() == Some("minecraft:jukebox"))
    }

    fn with_record_state(ctx: &TickCtx<'_>, pos: Pos, has_record: bool) -> StateId {
        let want = if has_record { "true" } else { "false" };
        if let Some(cur) = ctx.states.descriptor(ctx.world.get(pos)) {
            let target = crate::vanilla::Descriptor::parse(cur).with("has_record", want);
            if let Some(id) = ctx.states.get(&target) {
                return id;
            }
        }
        let fallback = format!("minecraft:jukebox[has_record={want}]");
        ctx.states
            .get(&fallback)
            .expect("intern_companions registers both jukebox states")
    }

    fn start(ctx: &mut TickCtx<'_>, pos: Pos, seconds: u32) {
        // Vanilla changes HAS_RECORD with flag 2, then notifies all six
        // neighbours on the playing edge. The trailing second is part of
        // the powered interval (JukeboxSong.hasFinished).
        let loaded = Self::with_record_state(ctx, pos, true);
        ctx.set_shape_only(pos, loaded);
        ctx.vibrate(pos, crate::sculk::CHANGES);
        if matches!(ctx.item_entities.data_version, Some(3953..)) {
            // JukeboxBlock.getTicker returns null while empty. HAS_RECORD
            // creates a new ticker, after the already registered hoppers.
            ctx.tickers.retain(|&p| p != pos);
            ctx.tickers.push(pos);
        }
        ctx.world.jukebox_ticks.insert(pos, seconds * 20 + 20);
        ctx.comparator_out.insert(pos, 15);
        ctx.world.mark_dirty_comparator(pos);
        ctx.world.bump_gen();
        ctx.update_neighbors_at(pos);
    }

    fn stop(ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.world.jukebox_ticks.remove(&pos);
        ctx.comparator_out.remove(&pos);
        ctx.world.mark_dirty_comparator(pos);
        ctx.world.bump_gen();
        ctx.update_neighbors_at(pos);
    }

    pub(crate) fn take_record(ctx: &mut TickCtx<'_>, pos: Pos) {
        let empty = Self::with_record_state(ctx, pos, false);
        ctx.set_shape_only(pos, empty);
        ctx.vibrate(pos, crate::sculk::CHANGES);
        Self::stop(ctx, pos);
    }
}

impl BlockBehaviour for Jukebox {
    fn on_block_entity_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        // Test before advancing. A dropper inserts in scheduled ticks,
        // whereas a hopper can insert before or after this ticker runs.
        if let Some(left) = ctx.world.jukebox_ticks.get_mut(&pos) {
            if *left == 0 {
                Self::stop(ctx, pos);
            } else {
                *left -= 1;
            }
        }
    }

    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.inventories.remove(&pos);
        ctx.world.bump_inv_gen();
        Self::stop(ctx, pos);
    }

    fn ticks_as_block_entity(&self) -> bool {
        true
    }

    fn redstone_power(&self, world: &World, pos: Pos, _dir: Dir) -> u8 {
        15 * u8::from(world.jukebox_ticks.contains_key(&pos))
    }

    fn name(&self) -> &'static str {
        "jukebox"
    }
}

/// The cooldown a hopper takes after moving an item, in block-entity ticks.
///
/// `HopperBlockEntity.MOVE_ITEM_SPEED` — one transfer per 8 game ticks.
pub const HOPPER_COOLDOWN: i32 = 8;

/// A hopper's slot count.
pub const HOPPER_SLOTS: u8 = 5;

/// Ticks between a dispenser's trigger and its dispense.
///
/// `DispenserBlock.neighborChanged` schedules with delay 4.
pub const DISPENSER_DELAY: u64 = 4;

/// The assumed max stack size; see `crate::inventory`'s module docs.
const MERGE_LIMIT: u8 = 64;

/// A hopper.
///
/// Mechanics from `HopperBlockEntity` bytecode, pinned by capture:
///
/// - `pushItemsTick` runs every block-entity tick: decrement the cooldown,
///   stamp `tickedGameTime`, and when off cooldown try to move — **eject
///   first, then suck**; either success sets the cooldown to 8.
/// - `ejectItems` moves **one** item from the first occupied slot into the
///   container the hopper faces (first empty-or-mergeable slot, in slot order).
/// - `suckInItems` pulls one item from the first occupied slot of the container
///   above.
/// - Inserting into a **completely empty hopper** puts that hopper on cooldown
///   `8 - 1` when it has already ticked this game tick (it is earlier in the
///   block-entity order), else `8` — `tryMoveInItem`'s `tickedGameTime`
///   comparison, and the reason hopper order is observable.
/// - The `enabled` property gates everything; `HopperBlock` keeps it at
///   `!hasNeighborSignal` (no quasi-connectivity), written silently (flag 2).
pub struct Hopper<P: PowerSource> {
    /// The output direction — down, or one of the four horizontals.
    pub facing: Dir,
    /// Whether this state is the enabled (unpowered) one.
    pub enabled: bool,
    /// Disabled/enabled states (`off` = `enabled=false`).
    pub states: StatePair,
    /// How power and containers are read.
    pub power: P,
}

impl<P: PowerSource> Hopper<P> {
    fn is_empty(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        ctx.inventories
            .get(&pos)
            .is_none_or(crate::inventory::Inventory::is_empty)
    }

    fn is_full(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        inventory_is_full(ctx, pos, u32::from(HOPPER_SLOTS))
    }

    /// `ejectItems`: one item from our first occupied slot into the container
    /// we face — walked as segments, so a double chest fills as one container.
    fn eject(&self, ctx: &mut TickCtx<'_>, pos: Pos) -> bool {
        let target = pos.offset(self.facing);
        if self.facing == Dir::Down {
            if let Some(level) = self.power.composter_level(ctx.world, target) {
                return self.eject_into_composter(ctx, pos, target, level);
            }
        }
        let Some((seg_arr, seg_len)) = self.power.container_segments_fast(ctx.world, target) else {
            // `getAttachedContainer`: no container *block* in front — a
            // container cart overlapping that cell is the target instead.
            return self.eject_into_cart(ctx, pos, target);
        };
        let segments = &seg_arr[..seg_len];
        let side = self.facing.opposite();
        if segments
            .iter()
            .all(|(seg, slots)| inventory_is_full(ctx, *seg, *slots))
        {
            return false;
        }
        for slot in 0..HOPPER_SLOTS {
            let Some((id, count)) = ctx.inventory_slot(pos, slot) else {
                continue;
            };
            for (seg, seg_slots) in segments {
                if let Some(target_slot) =
                    insert_one(ctx, &self.power, Some(pos), *seg, *seg_slots, side, &id)
                {
                    // `CompoundContainer.setChanged` notifies both halves of a double chest.
                    for &(other, _) in segments {
                        if other != *seg {
                            ctx.poke_container_output(other);
                        }
                    }
                    let carried = ctx.take_slot_contents(pos, slot);
                    let remaining = count - 1;
                    ctx.set_inventory_slot(pos, slot, (remaining > 0).then_some((id, remaining)));
                    ctx.set_slot_contents(*seg, target_slot, carried);
                    return true;
                }
            }
        }
        false
    }

    /// `ComposterBlock.InputContainer`: a hopper pointing down into a composter
    /// at `level < 7` pushes one compostable item, raising `level` according to
    /// Vanilla's compost chance table and scheduling the 20-tick ready tick at
    /// `level == 7`.
    fn eject_into_composter(
        &self,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        target: Pos,
        level: u8,
    ) -> bool {
        if level >= 7 {
            return false;
        }
        for slot in 0..HOPPER_SLOTS {
            let Some((id, count)) = ctx.inventory_slot(pos, slot) else {
                continue;
            };
            let Some(chance) = compost_chance(&id) else {
                continue;
            };
            let remaining = count - 1;
            ctx.set_inventory_slot(pos, slot, (remaining > 0).then_some((id, remaining)));
            Composter::insert_item(ctx, target, level, chance);
            return true;
        }
        false
    }

    /// `suckInItems`: one item from the first occupied slot of the container
    /// above us — or, with no container there and no full block capping us,
    /// vacuum an item entity out of the suck column (the full block above from
    /// y+11/16 to y+2).
    fn suck(&self, ctx: &mut TickCtx<'_>, pos: Pos) -> bool {
        let source = pos.offset(Dir::Up);
        if let Some(level) = self.power.composter_level(ctx.world, source) {
            if level == 8
                && insert_one(
                    ctx,
                    &self.power,
                    None,
                    pos,
                    u32::from(HOPPER_SLOTS),
                    Dir::Up,
                    "minecraft:bone_meal",
                )
                .is_some()
            {
                Composter::empty(ctx, source);
                return true;
            }
            return false;
        }
        let Some((seg_arr, seg_len)) = self.power.container_segments_fast(ctx.world, source) else {
            // `getSourceContainer`: no container block above — a container
            // cart overlapping the cell above is the source instead, and it
            // comes before item pickup, which the check point (`y + 1.5`)
            // reaches even when the cart's box only pokes into the cell.
            if !ctx.minecarts.is_empty() {
                let center = [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 1.5,
                    f64::from(pos.z) + 0.5,
                ];
                if let Some(cart) = ctx.cart_container_at(center) {
                    return self.suck_from_cart(ctx, pos, cart);
                }
            }
            if ctx.item_entities.items.is_empty() || self.power.is_solid_at(ctx.world, source) {
                return false; // no items or a full block above blocks suction
            }
            return self.suck_entities(ctx, pos);
        };
        let segments = &seg_arr[..seg_len];
        // Segments in combined order: under a double chest, "the first
        // occupied slot of the container above" spans both halves.
        let mut attempted: Option<Pos> = None;
        for (seg, seg_slots) in segments {
            let Some(inv) = ctx.inventories.get(seg) else {
                continue;
            };
            if inv.is_empty() {
                continue;
            }
            let max_slot = (*seg_slots).min(255) as u8;
            let mut occupied: smallvec::SmallVec<[u8; 8]> = inv
                .stacks
                .iter()
                .filter(|s| s.count > 0 && s.slot < max_slot)
                .map(|s| s.slot)
                .collect();
            occupied.sort_unstable();
            if *seg_slots == FURNACE_SLOTS {
                occupied.reverse();
                occupied.retain(|slot| Furnace::gives(ctx, *seg, *slot));
            }
            for slot in occupied {
                if let Some((id, count)) = ctx.inventory_slot(*seg, slot) {
                    attempted.get_or_insert(*seg);
                    if let Some(target_slot) =
                        insert_one(ctx, &self.power, None, pos, u32::from(HOPPER_SLOTS), Dir::Up, &id)
                    {
                        let carried = ctx.take_slot_contents(*seg, slot);
                        let remaining = count - 1;
                        ctx.write_slot(*seg, slot, (remaining > 0).then_some((id, remaining)));
                        container_touched(ctx, *seg, *seg_slots, slot);
                        // `CompoundContainer.setChanged` notifies both halves of a double chest.
                        for &(s_pos, _) in segments {
                            ctx.poke_container_output(s_pos);
                        }
                        if *seg_slots == 1 && Jukebox::is_at(ctx, *seg) {
                            Jukebox::take_record(ctx, *seg);
                        }
                        ctx.set_slot_contents(pos, target_slot, carried);
                        return true;
                    }
                }
            }
        }
        // `tryTakeInItemFromSlot` on a take nothing fit: the item came out
        // and went back, and *both* halves ran the container's `setChanged`
        // — a failed pull still schedules every comparator watching the
        // source, every tick the hopper is enabled. Lithium's update
        // collection batches exactly this churn, and its gametest measures
        // the batching's visible effects.
        if attempted.is_some() {
            for &(s_pos, _) in segments {
                ctx.poke_container_output(s_pos);
            }
        }
        false
    }

    /// The cart half of [`Hopper::eject`]: one item from our first occupied
    /// slot into the container cart overlapping the facing cell.
    fn eject_into_cart(&self, ctx: &mut TickCtx<'_>, pos: Pos, target: Pos) -> bool {
        let center = [
            f64::from(target.x) + 0.5,
            f64::from(target.y) + 0.5,
            f64::from(target.z) + 0.5,
        ];
        let Some(cart) = ctx.cart_container_at(center) else {
            return false;
        };
        for slot in 0..HOPPER_SLOTS {
            if let Some((id, count)) = ctx.inventory_slot(pos, slot) {
                if let Some(target_slot) = cart_insert_one(ctx, &self.power, cart, &id) {
                    let carried = ctx.take_slot_contents(pos, slot);
                    let remaining = count - 1;
                    ctx.set_inventory_slot(pos, slot, (remaining > 0).then_some((id, remaining)));
                    ctx.set_cart_slot_contents(cart, target_slot, carried);
                    return true;
                }
            }
        }
        false
    }

    /// The cart half of [`Hopper::suck`]: one item from the cart's first
    /// occupied slot, in container order, into us.
    fn suck_from_cart(&self, ctx: &mut TickCtx<'_>, pos: Pos, cart: usize) -> bool {
        let slots = ctx.minecarts[cart]
            .inventory
            .as_ref()
            .map_or(0, |inv| inv.slots);
        for slot in 0..slots.min(255) as u8 {
            if let Some((id, count)) = ctx.cart_slot(cart, slot) {
                if let Some(target_slot) =
                    insert_one(ctx, &self.power, None, pos, u32::from(HOPPER_SLOTS), Dir::Up, &id)
                {
                    let carried = ctx.take_cart_slot_contents(cart, slot);
                    let remaining = count - 1;
                    ctx.set_cart_slot(cart, slot, (remaining > 0).then_some((id, remaining)));
                    ctx.set_slot_contents(pos, target_slot, carried);
                    return true;
                }
            }
        }
        false
    }

    /// `getItemsAtAndAbove` + `addItem(container, itemEntity)`: absorb the
    /// first intersecting item entity, whole stack when it fits. Vanilla only
    /// reports success — and takes the cooldown — when the entity was fully
    /// consumed; a partial absorb modifies both sides and returns false.
    fn suck_entities(&self, ctx: &mut TickCtx<'_>, pos: Pos) -> bool {
        let suck_min = [
            f64::from(pos.x),
            f64::from(pos.y) + 0.6875,
            f64::from(pos.z),
        ];
        let suck_max = [
            f64::from(pos.x) + 1.0,
            f64::from(pos.y) + 2.0,
            f64::from(pos.z) + 1.0,
        ];
        for index in 0..ctx.item_entities.items.len() {
            let (item_id, count) = {
                let entity = &ctx.item_entities.items[index];
                if entity.removed {
                    continue;
                }
                let (emin, emax) = crate::entity::item_aabb(entity.pos);
                let intersects = emin[0] < suck_max[0]
                    && emax[0] > suck_min[0]
                    && emin[1] < suck_max[1]
                    && emax[1] > suck_min[1]
                    && emin[2] < suck_max[2]
                    && emax[2] > suck_min[2];
                if !intersects {
                    continue;
                }
                (entity.item.0.clone(), entity.item.1)
            };
            let mut absorbed = 0u8;
            let mut landed_slot = None;
            while absorbed < count {
                let Some(slot) = insert_one(
                    ctx,
                    &self.power,
                    None,
                    pos,
                    u32::from(HOPPER_SLOTS),
                    Dir::Up,
                    &item_id,
                ) else {
                    break;
                };
                landed_slot = Some(slot);
                absorbed += 1;
            }
            if absorbed == count {
                let entity_id = ctx.item_entities.items[index].id;
                ctx.item_entities.items[index].removed = true;
                // A contents-carrying item (a dropped shulker box) lands its
                // slots in the hopper stack it was absorbed into.
                if let Some(carried) = ctx.item_entities.contents.remove(&entity_id) {
                    if let Some(slot) = landed_slot {
                        ctx.set_slot_contents(pos, slot, Some(carried));
                    }
                }
                return true;
            } else if absorbed > 0 {
                ctx.item_entities.items[index].item.1 = count - absorbed;
                return false;
            }
        }
        false
    }
}

impl<P: PowerSource> BlockBehaviour for Hopper<P> {
    /// `HopperBlock.checkPoweredState`: enabled tracks `!hasNeighborSignal`,
    /// written silently.
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let powered = self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos);
        let enabled = !powered;
        if enabled != self.enabled {
            // Flag 2 still notifies observers through updateShape.
            ctx.set_shape_only(pos, self.states.get(enabled));
        }
    }

    /// `HopperBlockEntity.pushItemsTick`.
    fn on_block_entity_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        {
            let state = ctx.hopper_state.entry(pos).or_default();
            state.cooldown -= 1;
            state.ticked_at = ctx.tick as i64;
            if state.cooldown > 0 {
                return;
            }
            state.cooldown = 0;
        }
        if !self.enabled {
            return;
        }
        let mut moved = false;
        if !self.is_empty(ctx, pos) {
            moved = self.eject(ctx, pos);
        }
        if !self.is_full(ctx, pos) {
            moved |= self.suck(ctx, pos);
        }
        if moved {
            ctx.hopper_state.entry(pos).or_default().cooldown = HOPPER_COOLDOWN;
        }
    }

    /// `HopperBlockEntity.entityInside`: an item entity inside the hopper's own
    /// bowl (`y + 11/16 .. y + 1`) is sucked directly without being blocked by a
    /// full cube placed above the hopper (e.g. a confined chicken laying an egg
    /// inside a glass-covered hopper).
    fn on_entity_inside(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if !self.enabled || ctx.item_entities.items.is_empty() {
            return;
        }
        let on_cooldown = ctx
            .hopper_state
            .get(&pos)
            .is_some_and(|s| s.cooldown > 0);
        if on_cooldown || self.is_full(ctx, pos) {
            return;
        }
        let bowl_min = [
            f64::from(pos.x),
            f64::from(pos.y) + 0.6875,
            f64::from(pos.z),
        ];
        let bowl_max = [
            f64::from(pos.x) + 1.0,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 1.0,
        ];
        for index in 0..ctx.item_entities.items.len() {
            let (item_id, count) = {
                let entity = &ctx.item_entities.items[index];
                if entity.removed {
                    continue;
                }
                // `ItemEntity.tick` only runs `move()` -> `applyEffectsFromBlocks()`
                // on non-resting ticks (`!onGround || horizontalVel > 1e-5 || (tickCount + id) % 4 == 0`).
                let h_sqr = entity.vel[0] * entity.vel[0] + entity.vel[2] * entity.vel[2];
                let awake = !entity.on_ground
                    || entity.pos != entity.prev_pos
                    || h_sqr > 1.0e-5
                    || (entity.tick_count + entity.id).is_multiple_of(4);
                if !awake {
                    continue;
                }
                let (emin, emax) = crate::entity::item_aabb(entity.pos);
                let intersects = emin[0] < bowl_max[0]
                    && emax[0] > bowl_min[0]
                    && emin[1] < bowl_max[1]
                    && emax[1] > bowl_min[1]
                    && emin[2] < bowl_max[2]
                    && emax[2] > bowl_min[2];
                if !intersects {
                    continue;
                }
                (entity.item.0.clone(), entity.item.1)
            };
            let mut absorbed = 0u8;
            let mut landed_slot = None;
            while absorbed < count {
                let Some(slot) = insert_one(
                    ctx,
                    &self.power,
                    None,
                    pos,
                    u32::from(HOPPER_SLOTS),
                    Dir::Up,
                    &item_id,
                ) else {
                    break;
                };
                landed_slot = Some(slot);
                absorbed += 1;
            }
            if absorbed == count {
                let entity_id = ctx.item_entities.items[index].id;
                ctx.item_entities.items[index].removed = true;
                if let Some(carried) = ctx.item_entities.contents.remove(&entity_id) {
                    if let Some(slot) = landed_slot {
                        ctx.set_slot_contents(pos, slot, Some(carried));
                    }
                }
                ctx.hopper_state.entry(pos).or_default().cooldown = HOPPER_COOLDOWN;
                return;
            } else if absorbed > 0 {
                ctx.item_entities.items[index].item.1 = count - absorbed;
                return;
            }
        }
    }

    fn ticks_as_block_entity(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "hopper"
    }
}

/// `minecraft:cactus` (`CactusBlock`): 14/16 × 15/16 × 14/16 collision shape
/// (in `collision.rs`), damages touching item entities and minecarts in
/// `Phase::Entities` / `minecart::tick_minecart_blocked`.
pub struct Cactus;

impl BlockBehaviour for Cactus {
    fn name(&self) -> &'static str {
        "cactus"
    }
}

/// Whether every slot of the container at `pos` holds a full stack.
/// `BaseRailBlock.neighborChanged` → `canSurvive`: every rail needs a rigid
/// top face under it, and one whose support vanishes is destroyed on the
/// spot, dropping itself (`destroyBlock(pos, true)`). Returns `true` when the
/// rail popped — the caller's own update logic is moot then.
///
/// Rigid support is read as "sturdy top face, or a hopper": dust's
/// `canSurviveOn` table covers the full cubes (an observer supports a rail
/// while conducting nothing), and the hopper's rim is rigid support vanilla
/// accepts rails on (lithium's storage-cart machine runs a rail over one)
/// even though dust cannot sit there. The drop lands at
/// the cell centre with no velocity — vanilla scatters it with world random,
/// which nothing measured reads.
pub(crate) fn rail_pops_off<P: PowerSource>(
    power: &P,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    item: &'static str,
) -> bool {
    let has_support = |at: Pos| {
        power.rail_support_at(ctx, at)
            || ctx
                .states
                .descriptor(ctx.world.get(at))
                .is_some_and(|descriptor| crate::state::block_name(descriptor) == "minecraft:hopper")
    };
    let below_supported = has_support(pos.offset(Dir::Down));
    // `BaseRailBlock.shouldBeRemoved`: an ascending rail also needs rigid
    // support on the side it climbs toward.
    let side_supported = match power.rail_shape(ctx.world, pos).map(|(shape, _)| shape) {
        Some(crate::minecart::RailShape::AscendingEast) => has_support(pos.offset(Dir::East)),
        Some(crate::minecart::RailShape::AscendingWest) => has_support(pos.offset(Dir::West)),
        Some(crate::minecart::RailShape::AscendingNorth) => has_support(pos.offset(Dir::North)),
        Some(crate::minecart::RailShape::AscendingSouth) => has_support(pos.offset(Dir::South)),
        _ => true,
    };
    if below_supported && side_supported {
        return false;
    }
    ctx.pop_item(pos, item);
    // `Level.removeBlock` leaves the water of a waterlogged one.
    let left = ctx.state_without_block(pos);
    ctx.set(pos, left);
    true
}

/// A rail in water: the rail itself, plus `BaseRailBlock.updateShape`, which
/// sets the water flowing.
pub(crate) struct WetRail<R: crate::fluid::FluidWorld> {
    pub(crate) rail: Box<dyn BlockBehaviour>,
    pub(crate) rules: R,
}

impl<R: crate::fluid::FluidWorld + 'static> BlockBehaviour for WetRail<R> {
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        crate::fluid::schedule_fluid(ctx, pos);
    }

    fn on_fluid_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        crate::fluid::spread(&self.rules, ctx, pos, crate::fluid::WaterKind::Source);
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        self.rail.on_neighbor_changed(ctx, pos, from);
    }

    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.rail.on_placed(ctx, pos);
    }

    fn on_state_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.rail.on_state_changed(ctx, pos);
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.rail.on_scheduled_tick(ctx, pos);
    }

    fn on_entity_inside(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.rail.on_entity_inside(ctx, pos);
    }

    fn name(&self) -> &'static str {
        self.rail.name()
    }
}

fn inventory_is_full(ctx: &TickCtx<'_>, pos: Pos, slots: u32) -> bool {
    let Some(inventory) = ctx.inventories.get(&pos) else {
        return slots == 0;
    };
    (0..slots.min(255) as u8).all(|slot| {
        inventory.slot_blocked(slot)
            || inventory
                .stacks
                .iter()
                .any(|stack| stack.slot == slot && stack.count >= MERGE_LIMIT)
    })
}

/// `HopperBlockEntity.addItem`/`tryMoveInItem`: place one `id` item into the
/// first slot of `target` that is empty or mergeable, in slot order.
///
/// `source_hopper` is the ticking hopper doing the insert, if any — the
/// destination-cooldown rule needs its `tickedGameTime`.
fn insert_one<P: PowerSource>(
    ctx: &mut TickCtx<'_>,
    power: &P,
    source_hopper: Option<Pos>,
    target: Pos,
    target_slots: u32,
    side: Dir,
    id: &str,
) -> Option<u8> {
    match target_slots {
        FURNACE_SLOTS => return Furnace::insert(ctx, target, side, id, power.max_stack_of(id)),
        crate::inventory::SHELF_SLOTS => return insert_book(ctx, target, id),
        _ => {}
    }
    // `ShulkerBoxBlockEntity.canPlaceItemThroughFace`: no box goes into a box.
    if crate::vanilla::is_shulker_box(id) {
        let holder = ctx.states.descriptor(ctx.world.get(target)).unwrap_or_default();
        if crate::vanilla::is_shulker_box(crate::state::block_name(holder)) {
            return None;
        }
    }
    let target_was_empty = ctx
        .inventories
        .get(&target)
        .is_none_or(crate::inventory::Inventory::is_empty);
    // JukeboxBlockEntity.canPlaceItem accepts one playable disc only.
    if target_slots == 1 && Jukebox::is_at(ctx, target) {
        let (_, seconds) = jukebox_song(id)?;
        if !target_was_empty {
            return None;
        }
        if matches!(ctx.item_entities.data_version, Some(3953..)) {
            // JukeboxSongPlayer starts by updating all six neighbours,
            // then the block entity's setChanged updates comparators.
            ctx.write_slot(target, 0, Some((id.to_string(), 1)));
            Jukebox::start(ctx, target, seconds);
            ctx.poke_container_output(target);
        } else {
            ctx.set_inventory_slot(target, 0, Some((id.to_string(), 1)));
            Jukebox::start(ctx, target, seconds);
        }
        return Some(0);
    }
    let is_crafter = target_slots == 9 && power.crafter_at(ctx.world, target);
    for slot in 0..target_slots.min(255) as u8 {
        if ctx
            .inventories
            .get(&target)
            .is_some_and(|inventory| inventory.slot_blocked(slot))
        {
            continue;
        }
        match ctx.inventory_slot(target, slot) {
            None => {
                ctx.set_inventory_slot(target, slot, Some((id.to_string(), 1)));
                // A previously-empty destination hopper is put on cooldown by
                // the *inserter*: 7 when it already ticked this game tick,
                // 8 otherwise.
                if target_was_empty && power.hopper_at(ctx.world, target) {
                    let source_ticked = source_hopper
                        .and_then(|p| ctx.hopper_state.get(&p))
                        .map(|s| s.ticked_at);
                    let already_ticked = match source_ticked {
                        Some(source) => {
                            ctx.hopper_state.entry(target).or_default().ticked_at >= source
                        }
                        None => false,
                    };
                    ctx.hopper_state.entry(target).or_default().cooldown =
                        HOPPER_COOLDOWN - i32::from(already_ticked);
                }
                return Some(slot);
            }
            Some((existing, count)) if existing == id && count < power.max_stack_of(id) => {
                // `CrafterBlockEntity.smallerStackExist`: never stack onto a
                // slot while a later enabled slot is empty or holds a smaller
                // stack of the same item.
                if is_crafter {
                    let smaller_later = ((slot + 1)..9).any(|later| {
                        if ctx
                            .inventories
                            .get(&target)
                            .is_some_and(|inv| inv.slot_blocked(later))
                        {
                            return false;
                        }
                        match ctx.inventory_slot(target, later) {
                            None => true,
                            Some((other_id, other_count)) => {
                                other_id == existing && other_count < count
                            }
                        }
                    });
                    if smaller_later {
                        continue;
                    }
                }
                ctx.set_inventory_slot(target, slot, Some((existing, count + 1)));
                return Some(slot);
            }
            Some(_) => continue,
        }
    }
    None
}

/// [`insert_one`], into a container cart: first empty or stackable slot.
/// No cooldown clause — vanilla's applies to `HopperBlockEntity` only, and a
/// hopper *minecart* is not one.
fn cart_insert_one<P: PowerSource>(
    ctx: &mut TickCtx<'_>,
    power: &P,
    cart: usize,
    id: &str,
) -> Option<u8> {
    let slots = ctx.minecarts[cart]
        .inventory
        .as_ref()
        .map_or(0, |inv| inv.slots);
    for slot in 0..slots.min(255) as u8 {
        match ctx.cart_slot(cart, slot) {
            None => {
                ctx.set_cart_slot(cart, slot, Some((id.to_string(), 1)));
                return Some(slot);
            }
            Some((existing, count)) if existing == id && count < power.max_stack_of(id) => {
                ctx.set_cart_slot(cart, slot, Some((existing, count + 1)));
                return Some(slot);
            }
            Some(_) => continue,
        }
    }
    None
}

/// A tripwire string.
///
/// `entityInside` powers the wire and schedules a 10-tick recheck; the
/// recheck holds it powered while anything still touches the string's box
/// (the bottom half of the cell, unattached) and releases it after. Either
/// way the hooks at its ends look again.
pub struct TripWire {
    /// Whether this state is powered.
    pub powered: bool,
    /// An attached string has a much thinner sensing box.
    pub attached: bool,
    /// Unpowered/powered states.
    pub states: StatePair,
    /// Whether it runs on to each of [`crate::wall::SIDES`].
    pub joined: [bool; 4],
    /// This state with one side changed.
    pub toggled: [Option<StateId>; 4],
}

impl TripWire {
    fn press(&self, ctx: &mut TickCtx<'_>, pos: Pos, powered: bool) {
        let state = self.states.get(powered);
        ctx.set(pos, state);
        crate::tripwire::update_source(ctx, pos, state);
    }

    fn occupied_swept(&self, ctx: &TickCtx<'_>, pos: Pos, swept: bool) -> bool {
        // TripWireBlock.SHAPE_ATTACHED and SHAPE_NOT_ATTACHED. Entering
        // the cell only triggers the check. It does not guarantee contact.
        let (base, top) = if self.attached { (1.0 / 16.0, 2.5 / 16.0) } else { (0.0, 0.5) };
        let min = [f64::from(pos.x), f64::from(pos.y) + base, f64::from(pos.z)];
        let max = [
            f64::from(pos.x) + 1.0,
            f64::from(pos.y) + top,
            f64::from(pos.z) + 1.0,
        ];
        let items = ctx
            .item_entities
            .items
            .iter()
            .filter(|item| !item.removed)
            .map(|item| {
                let (mut emin, mut emax) = crate::entity::item_aabb(item.pos);
                if swept {
                    let (pmin, pmax) = crate::entity::item_aabb(item.prev_pos);
                    for axis in 0..3 {
                        emin[axis] = emin[axis].min(pmin[axis]);
                        emax[axis] = emax[axis].max(pmax[axis]);
                    }
                }
                (emin, emax)
            });
        let others = ctx
            .item_entities
            .others
            .iter()
            .map(|body| (body.min, body.max));
        let hit_non_arrow = items
            .chain(others)
            .any(|(emin, emax)| (0..3).all(|axis| emin[axis] < max[axis] && emax[axis] > min[axis]));
        if hit_non_arrow {
            return true;
        }
        if swept {
            ctx.item_entities
                .arrow_swept_segments
                .iter()
                .any(|&(start, end)| {
                    crate::projectiles::arrow_segment_intersects_box(start, end, min, max)
                })
        } else {
            ctx.item_entities
                .arrow_aabbs
                .iter()
                .any(|&(emin, emax)| (0..3).all(|axis| emin[axis] < max[axis] && emax[axis] > min[axis]))
        }
    }
}

impl BlockBehaviour for TripWire {
    fn on_entity_inside(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if !self.powered && self.occupied_swept(ctx, pos, true) {
            self.press(ctx, pos, true);
            ctx.schedule(pos, 10, TickPriority::Normal);
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if !self.powered {
            return;
        }
        if self.occupied_swept(ctx, pos, false) {
            ctx.schedule(pos, 10, TickPriority::Normal);
        } else {
            self.press(ctx, pos, false);
        }
    }

    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        let Some(side) = crate::wall::SIDES.iter().position(|&dir| dir == from) else {
            return;
        };
        let neighbour = ctx.world.get(pos.offset(from));
        if crate::tripwire::string_joins(ctx, neighbour, from) != self.joined[side] {
            if let Some(state) = self.toggled[side] {
                ctx.set_shape_only(pos, state);
            }
        }
    }

    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        crate::tripwire::update_source(ctx, pos, ctx.world.get(pos));
    }

    /// Cut string counts as pressed, one last time.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        crate::tripwire::update_source(ctx, pos, self.states.on);
    }

    fn name(&self) -> &'static str {
        "tripwire"
    }
}

/// A plain rail: a switch where three others meet it, and like every
/// `BaseRailBlock` it pops off a vanished support.
pub struct PlainRail<P: PowerSource> {
    /// The track shape of this state.
    pub shape: crate::minecart::RailShape,
    /// The world's power rules — solidity, for the support-pop check.
    pub power: P,
}

impl<P: PowerSource + 'static> BlockBehaviour for PlainRail<P> {
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        crate::rail_shape::place_rail(&self.power, ctx, pos, self.shape);
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if rail_pops_off(&self.power, ctx, pos, "minecraft:rail") {
            return;
        }
        // Vanilla turns a switch only for a change made by a signal source,
        // which this engine's updates do not name. Another rail never is one,
        // detector rails aside.
        let near = pos.offset(from);
        let by_rail = self.power.rail_shape(ctx.world, near).is_some()
            && !self.power.is_detector_rail(ctx.world, near);
        if !by_rail {
            crate::rail_shape::update_switch(&self.power, ctx, pos, self.shape);
        }
    }

    fn name(&self) -> &'static str {
        "rail"
    }
}

/// A dropper or dispenser.
///
/// Trigger mechanics from `DispenserBlock.neighborChanged`: powered is
/// `hasNeighborSignal(pos) || hasNeighborSignal(pos.above())` — full
/// quasi-connectivity, no direction skips — and a rising edge schedules a
/// 4-tick delay while updating `triggered` with shape notifications (flag 2).
///
/// Dispensing: a dropper facing a container moves one item into it
/// (`HopperBlockEntity.addItem` semantics). With no container in front — and
/// always, for a dispenser — the item leaves the world as an item entity,
/// which is Milestone B; the engine decrements the slot and the departure is
/// exactly what container NBT shows.
///
/// # Known simplification
///
/// Vanilla picks a **random occupied slot** (`getRandomSlot`); the engine
/// deterministically takes the first occupied slot. Identical whenever at most
/// one slot is occupied, which conformance structures keep to.
pub struct Dropper<P: PowerSource> {
    /// The output direction.
    pub facing: Dir,
    /// Whether this state is the triggered one.
    pub triggered: bool,
    /// Untriggered/triggered states.
    pub states: StatePair,
    /// True for a dispenser (never inserts into containers).
    pub dispenser: bool,
    /// How power and containers are read.
    pub power: P,
}

/// `TargetBlock.tick` resets the signal once per hit window.
pub(crate) struct Target {
    pub(crate) off: StateId,
}

impl BlockBehaviour for Target {
    fn name(&self) -> &'static str {
        "target"
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.set(pos, self.off);
    }

    /// `TargetBlock.onPlace`: one that arrives lit has left the tick that was
    /// to put it out behind, so it goes out at once. Flags 18 tell nobody, and
    /// neither does the write that placed it, now that its state is gone.
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if ctx.world.get(pos) != self.off && !ctx.ticks.is_pending(pos) {
            ctx.set_quiet(pos, self.off);
        }
    }
}

impl<P: PowerSource> Dropper<P> {
    /// The cart `item` becomes in front of the dispenser at `pos`, and where.
    fn cart_spawn(
        &self,
        ctx: &TickCtx<'_>,
        pos: Pos,
        item: &str,
    ) -> Option<(&'static str, [f64; 3])> {
        let kind = [
            "minecraft:minecart",
            "minecraft:chest_minecart",
            "minecraft:furnace_minecart",
            "minecraft:tnt_minecart",
            "minecraft:hopper_minecart",
        ]
        .into_iter()
        .find(|kind| *kind == item)?;
        let front = pos.offset(self.facing);
        let lift = if let Some((shape, _)) = self.power.rail_shape(ctx.world, front) {
            if shape.is_ascending() { 0.6 } else { 0.1 }
        } else if ctx.world.get(front) == StateId::AIR {
            let (shape, _) = self.power.rail_shape(ctx.world, front.offset(Dir::Down))?;
            if self.facing != Dir::Down && shape.is_ascending() { -0.4 } else { -0.9 }
        } else {
            return None;
        };
        let (dx, dy, dz) = self.facing.delta();
        let at = [
            f64::from(pos.x) + 0.5 + f64::from(dx) * 1.125,
            f64::from(pos.y + dy) + lift,
            f64::from(pos.z) + 0.5 + f64::from(dz) * 1.125,
        ];
        Some((kind, at))
    }
}

impl<P: PowerSource> Dropper<P> {
    #[inline]
    fn has_signal(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos)
    }
}

impl<P: PowerSource> BlockBehaviour for Dropper<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let powered = self.has_signal(ctx, pos) || self.has_signal(ctx, pos.offset(Dir::Up));
        if powered && !self.triggered {
            ctx.schedule(pos, DISPENSER_DELAY, TickPriority::Normal);
            ctx.set_shape_only(pos, self.states.get(true));
        } else if !powered && self.triggered {
            ctx.set_shape_only(pos, self.states.get(false));
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let slots = 9u8;
        // `DispenserBlockEntity.getRandomSlot`: reservoir-sample the occupied
        // slots — one `nextInt(n)` per candidate, n counting up from 1. With
        // no seeded rng the engine keeps its deterministic first-occupied
        // choice, which the conformance goldens were recorded against (their
        // dispensers hold one stack, where the two rules agree).
        let occupied: Vec<u8> = (0..slots)
            .filter(|s| ctx.inventory_slot(pos, *s).is_some())
            .collect();
        let chosen = if let Some(rng) = ctx.item_entities.rng.as_mut() {
            let mut chosen = None;
            for (i, s) in occupied.iter().enumerate() {
                if rng.next_int(i as i32 + 1) == 0 {
                    chosen = Some(*s);
                }
            }
            chosen
        } else {
            (0..slots).find(|s| ctx.inventory_slot(pos, *s).is_some())
        };
        let Some(slot) = chosen else {
            ctx.vibrate(pos, crate::sculk::OPENS);
            return; // empty: vanilla just clicks
        };
        let Some((id, count)) = ctx.inventory_slot(pos, slot) else {
            return;
        };
        if self.dispenser
            && matches!(
                id.as_str(),
                "minecraft:arrow"
                    | "minecraft:spectral_arrow"
                    | "minecraft:tipped_arrow"
                    | "arrow"
                    | "spectral_arrow"
                    | "tipped_arrow"
            )
        {
            // Vanilla 1.21+ `ProjectileDispenseBehavior` / `DispenseConfig.DEFAULT`:
            // `DispenserBlock.getDispensePosition(source, 0.7, Vec3(0, 0.1, 0))`,
            // then `Projectile.shoot(dx, dy, dz, 1.1f, 6.0f)`.
            let (dx, dy, dz) = self.facing.delta();
            let sx = f64::from(pos.x) + 0.5 + 0.7 * f64::from(dx);
            let sy = f64::from(pos.y) + 0.5 + 0.7 * f64::from(dy) + 0.1;
            let sz = f64::from(pos.z) + 0.5 + 0.7 * f64::from(dz);
            let mut vx = f64::from(dx);
            let mut vy = f64::from(dy);
            let mut vz = f64::from(dz);
            let norm = (vx * vx + vy * vy + vz * vz).sqrt();
            if norm > 1e-9 {
                vx /= norm;
                vy /= norm;
                vz /= norm;
            }
            if let Some(rng) = ctx.item_entities.rng.as_mut() {
                const DEV: f64 = 0.0172275 * 6.0;
                vx += rng.triangle(0.0, DEV);
                vy += rng.triangle(0.0, DEV);
                vz += rng.triangle(0.0, DEV);
            }
            let arrow_power = f64::from(1.1_f32);
            ctx.item_entities
                .pending_spawns
                .push(crate::entity::PendingSpawn::Arrow {
                    pos: [sx, sy, sz],
                    vel: [vx * arrow_power, vy * arrow_power, vz * arrow_power],
                    pickup: 1,
                    damage: 2.0,
                });
            let remaining = count - 1;
            ctx.set_inventory_slot(pos, slot, (remaining > 0).then(|| (id.clone(), remaining)));
            return;
        }
        if self.dispenser && matches!(id.as_str(), "minecraft:wind_charge" | "wind_charge") {
            // Vanilla `WindChargeItem.createDispenseConfig()` + `asProjectile`:
            // spawns at `center + 1.0 * facing` with velocity `triangle(dir, 0.11485)`.
            let (dx, dy, dz) = self.facing.delta();
            let sx = f64::from(pos.x) + 0.5 + f64::from(dx);
            let sy = f64::from(pos.y) + 0.5 + f64::from(dy);
            let sz = f64::from(pos.z) + 0.5 + f64::from(dz);
            let (mut vx, mut vy, mut vz) = (f64::from(dx), f64::from(dy), f64::from(dz));
            if let Some(rng) = ctx.item_entities.rng.as_mut() {
                const DEV: f64 = 0.11485000000000001;
                vx += (rng.next_double() - rng.next_double()) * DEV;
                vy += (rng.next_double() - rng.next_double()) * DEV;
                vz += (rng.next_double() - rng.next_double()) * DEV;
                // MC 26.4+ (`ShootProjectileDispenseBehavior` + `wind_charge.json`):
                // `playSuccessSound` samples `pitch = UniformFloat(1/3, 0.5)` from `level.random`.
                if matches!(ctx.item_entities.data_version, Some(5116..)) {
                    rng.skip_float();
                }
            }
            ctx.item_entities
                .pending_spawns
                .push(crate::entity::PendingSpawn::WindCharge {
                    kind: "minecraft:wind_charge",
                    pos: [sx, sy, sz],
                    vel: [vx, vy, vz],
                });
            let remaining = count - 1;
            ctx.set_inventory_slot(pos, slot, (remaining > 0).then(|| (id.clone(), remaining)));
            return;
        }
        if self.dispenser && crate::vanilla::is_projectile_egg(&id) {
            let target = pos.offset(self.facing);
            let states = ctx.states;
            let destination = states.descriptor(ctx.world.get(target)).unwrap_or_default();
            let version = ctx.item_entities.data_version;
            // A hopper can insert an egg, or a piston move the target, after
            // load-time validation. Never silently eject an ordinary item.
            if !crate::vanilla::measured_egg_version(version)
                || !matches!(id.as_str(), "minecraft:egg" | "egg")
                || self.facing.axis() == 1
                || destination.split('[').next() != Some("minecraft:target")
            {
                ctx.item_entities.refusal.get_or_insert_with(|| format!(
                    "dispenser at {pos:?}: unsupported {id} launch into {destination} at \
                     {target:?}, DataVersion {version:?}. Only horizontal launches of a plain \
                     egg into an adjacent target are measured"
                ));
                return;
            }
            ctx.item_entities.launch_egg(pos, self.facing);
            ctx.set_inventory_slot(pos, slot, (count > 1).then(|| (id, count - 1)));
            return;
        }
        // `ShulkerBoxDispenseBehavior`: a dispenser holding a shulker box
        // *places* it as a block in front. Facing comes from
        // `DirectionalPlaceContext`: the dispense direction when the block
        // below the target is empty, straight up otherwise.
        if self.dispenser && crate::vanilla::has_dynamic_shape(&id) {
            let front = pos.offset(self.facing);
            if ctx.world.in_sim_bounds(front) && ctx.world.get(front) == StateId::AIR {
                let below_empty = ctx.world.get(front.offset(Dir::Down)) == StateId::AIR;
                let facing = if below_empty { self.facing } else { Dir::Up };
                let descriptor = format!("{}[facing={}]", id, dir_name(facing));
                if let Some(state) = ctx.states.get(&descriptor) {
                    let carried = ctx.take_slot_contents(pos, slot);
                    let remaining = count - 1;
                    ctx.set_inventory_slot(
                        pos,
                        slot,
                        (remaining > 0).then(|| (id.clone(), remaining)),
                    );
                    // The placed box keeps the item's slots. Registered before
                    // the write so the update cascade reads a full container —
                    // and each stack lands through the *logged* slot setter, so
                    // the trace records the container coming into existence the
                    // way a vanilla snapshot diff sees it (net across the tick).
                    ctx.inventories.insert(
                        front,
                        crate::inventory::Inventory {
                            slots: 27,
                            stacks: Vec::new(),
                            blocked_slots: 0,
                        },
                    );
                    ctx.world.bump_inv_gen();
                    for stack in carried.unwrap_or_default() {
                        ctx.set_inventory_slot(
                            front,
                            stack.slot,
                            Some((stack.id.clone(), stack.count)),
                        );
                        if let Some(contents) = stack.contents {
                            ctx.set_slot_contents(front, stack.slot, Some(contents));
                        }
                    }
                    ctx.set(front, state);
                    ctx.vibrate(front, crate::sculk::PLACED);
                }
                // State never interned: nothing can be placed; the item stays,
                // exactly as a failed OptionalDispenseItemBehavior keeps it.
                return;
            }
            // Front obstructed: the placement fails and the item stays put.
            return;
        }
        // `MinecartDispenseItemBehavior`: onto the rail in front, or the one
        // below it, nudged clear of the dispenser. Nowhere else, so the item
        // is thrown like any other.
        if self.dispenser {
            if let Some((kind, at)) = self.cart_spawn(ctx, pos, &id) {
                ctx.item_entities
                    .pending_spawns
                    .push(crate::entity::PendingSpawn::DispensedMinecart { kind, pos: at });
                let remaining = count - 1;
                ctx.set_inventory_slot(pos, slot, (remaining > 0).then(|| (id.clone(), remaining)));
                return;
            }
        }
        // The behaviour of `Blocks.TNT`: lit, with the hop of its constructor.
        if self.dispenser && id == "minecraft:tnt" {
            let front = pos.offset(self.facing);
            Tnt::<P>::light(ctx, front);
            ctx.vibrate(front, crate::sculk::SPAWNED);
            ctx.set_inventory_slot(pos, slot, (count > 1).then(|| (id, count - 1)));
            return;
        }
        // `ArmorStandItem`'s dispense behaviour: the stand appears at the
        // front cell's floor centre, facing away — a real entity spawn, the
        // one non-block thing a dispenser produces that this engine models.
        // (A splash potion, by contrast, is a thrown projectile; it falls
        // through to the default eject below and leaves the world, which for
        // the measured machine — a fire-resistance splash that only cancels
        // burning, and this engine burns nothing — changes no outcome.)
        if self.dispenser && id == "minecraft:armor_stand" {
            let front = pos.offset(self.facing);
            ctx.item_entities
                .pending_spawns
                .push(crate::entity::PendingSpawn::Body {
                    kind: "minecraft:armor_stand",
                    pos: [
                        f64::from(front.x) + 0.5,
                        f64::from(front.y),
                        f64::from(front.z) + 0.5,
                    ],
                });
            let remaining = count - 1;
            ctx.set_inventory_slot(pos, slot, (remaining > 0).then(|| (id.clone(), remaining)));
            return;
        }
        // The bucket family. `DispenseItemBehavior`'s static block registers
        // `$3` for every filled bucket and `$4` for the empty one; both end in
        // `consumeWithRemainder`, which is why the two directions are one code
        // path with the roles swapped. Measured in `bucket_dispense.json` and
        // `bucket_pickup.json` — see `crate::vanilla::bucket_dispense`.
        if self.dispenser {
            match crate::vanilla::bucket_dispense(&id) {
                Some(crate::vanilla::BucketDispense::Empties { block }) => {
                    let front = pos.offset(self.facing);
                    // `SolidBucketItem.emptyContents` gates on `isEmptyBlock`,
                    // and `BucketItem`'s gate reduces to the same thing for a
                    // dispenser (no living entity, so no shift, and no hit
                    // result): strictly air, not "replaceable".
                    if ctx.world.in_sim_bounds(front) && ctx.world.get(front) == StateId::AIR {
                        let state = ctx.states.get(block).unwrap_or_else(|| {
                            panic!(
                                "dispenser at {pos:?} holds {id}, whose contents are {block}, \
                                 but that state was never interned — every loader must call \
                                 `vanilla::dispensable_states` before building the behaviour table"
                            )
                        });
                        // Flags 3: neighbour updates, so the observers watching
                        // this cell pulse two ticks later
                        // (`bucket_dispense.json` ticks 13 → 15 → 17).
                        ctx.set(front, state);
                        ctx.vibrate(front, crate::sculk::PLACED);
                        consume_with_remainder(
                            ctx,
                            pos,
                            slot,
                            &id,
                            count,
                            "minecraft:bucket",
                            self.facing,
                        );
                        return;
                    }
                    // `LiquidBlockContainer.placeLiquid`: a dry block that can
                    // hold water takes it and stays what it is.
                    let soaked = (id == "minecraft:water_bucket"
                        && ctx.world.in_sim_bounds(front))
                    .then(|| crate::vanilla::with_water(ctx.states, ctx.world.get(front)))
                    .flatten();
                    if let Some(soaked) = soaked {
                        ctx.set(front, soaked);
                        crate::fluid::schedule_fluid(ctx, front);
                        ctx.vibrate(front, crate::sculk::PLACED);
                        consume_with_remainder(
                            ctx,
                            pos,
                            slot,
                            &id,
                            count,
                            "minecraft:bucket",
                            self.facing,
                        );
                        return;
                    }
                    // Neither: `emptyContents` returns false and `$3` falls
                    // through to the default eject below, keeping nothing.
                }
                Some(crate::vanilla::BucketDispense::Fills) => {
                    let front = pos.offset(self.facing);
                    let front_descriptor = ctx
                        .states
                        .descriptor(ctx.world.get(front))
                        .unwrap_or_default()
                        .to_string();
                    if !ctx.world.in_sim_bounds(front) {
                        // Do not mutate pinned host-world fluid/powder-snow blocks outside sim_bounds.
                    } else {
                    match crate::vanilla::bucket_pickup(&front_descriptor) {
                        crate::vanilla::BucketPickupOutcome::Yields(item) => {
                            // Flags 11 — the extra bit over 3 is client-side
                            // re-render, so server-side this is the same
                            // neighbour-updating write.
                            ctx.set(front, StateId::AIR);
                            ctx.vibrate(front, crate::sculk::FLUID_TAKEN);
                            consume_with_remainder(ctx, pos, slot, &id, count, item, self.facing);
                            return;
                        }
                        crate::vanilla::BucketPickupOutcome::Drains => {
                            let wet = ctx.world.get(front);
                            let dry = crate::vanilla::without_water(ctx.states, wet);
                            let dry = dry.unwrap_or_else(|| {
                                panic!(
                                    "dispenser at {pos:?} drains {front_descriptor}, whose dry \
                                     state was never interned — every loader must call \
                                     `vanilla::intern_companions`"
                                )
                            });
                            ctx.set(front, dry);
                            ctx.vibrate(front, crate::sculk::FLUID_TAKEN);
                            consume_with_remainder(
                                ctx,
                                pos,
                                slot,
                                &id,
                                count,
                                "minecraft:water_bucket",
                                self.facing,
                            );
                            return;
                        }
                        crate::vanilla::BucketPickupOutcome::Unmeasured => panic!(
                            "dispenser at {pos:?} fires an empty bucket at {front_descriptor}, \
                             a BucketPickup block whose pickup this engine has not measured — \
                             capture it before trusting this run"
                        ),
                        // Not a pickup at all: eject, which is measured.
                        crate::vanilla::BucketPickupOutcome::Ejects => {}
                    }
                    }
                }
                Some(crate::vanilla::BucketDispense::Unmeasured) => panic!(
                    "dispenser at {pos:?} holds {id}, whose vanilla dispense behaviour spawns a \
                     mob as well as placing a block — unmeasured, so this engine refuses it \
                     rather than ejecting it and reporting a plausible wrong answer"
                ),
                None => {}
            }
        }
        if !self.dispenser {
            let front = pos.offset(self.facing);
            let side = self.facing.opposite();
            if let Some(segments) = self.power.container_segments(ctx.world, front) {
                for (seg, seg_slots) in &segments {
                    if let Some(target_slot) =
                        insert_one(ctx, &self.power, None, *seg, *seg_slots, side, &id)
                    {
                        for &(other, _) in &segments {
                            if other != *seg {
                                ctx.poke_container_output(other);
                            }
                        }
                        let carried = ctx.take_slot_contents(pos, slot);
                        let remaining = count - 1;
                        ctx.set_inventory_slot(
                            pos,
                            slot,
                            (remaining > 0).then(|| (id.clone(), remaining)),
                        );
                        ctx.set_slot_contents(*seg, target_slot, carried);
                        break;
                    }
                }
                // Insert refused (every segment full): the item stays put.
                return;
            }
            // DropperBlock also accepts a container minecart overlapping
            // the facing cell, including one protruding into a cauldron.
            let center = [front.x, front.y, front.z].map(|c| f64::from(c) + 0.5);
            if let Some(cart) = ctx.cart_container_at(center) {
                if let Some(target_slot) = cart_insert_one(ctx, &self.power, cart, &id) {
                    let carried = ctx.take_slot_contents(pos, slot);
                    ctx.set_inventory_slot(pos, slot, (count > 1).then(|| (id, count - 1)));
                    ctx.set_cart_slot_contents(cart, target_slot, carried);
                }
                return;
            }
        }
        // No container in front: the item is ejected into the world as an item
        // entity.
        let carried = ctx.take_slot_contents(pos, slot);
        let entity = spawn_dispensed_item(ctx, pos, self.facing, &id);
        if let Some(carried) = carried {
            ctx.item_entities.contents.insert(entity, carried);
        }
        let remaining = count - 1;
        ctx.set_inventory_slot(pos, slot, (remaining > 0).then_some((id, remaining)));
    }

    fn dispenser_facing(&self) -> Option<Dir> {
        self.dispenser.then_some(self.facing)
    }

    fn name(&self) -> &'static str {
        if self.dispenser {
            "dispenser"
        } else {
            "dropper"
        }
    }
}

/// Slots of a furnace: input, fuel, output. No other container has three.
pub(crate) const FURNACE_SLOTS: u32 = 3;

/// A furnace, blast furnace or smoker (`AbstractFurnaceBlockEntity`).
///
/// It keeps [`Working::Furnace`] timers only while it burns, cools or could
/// light, so a furnace used as a comparator source costs nothing. Saved burn
/// and cook times are not read: a furnace loaded mid-smelt starts that item
/// again.
pub struct Furnace {
    /// The same furnace unlit and lit.
    pub states: StatePair,
}

impl Furnace {
    fn block(ctx: &TickCtx<'_>, pos: Pos) -> &'static str {
        let state = ctx.states.descriptor(ctx.world.get(pos)).unwrap_or("");
        match crate::state::block_name(state) {
            "minecraft:blast_furnace" => "blast_furnace",
            "minecraft:smoker" => "smoker",
            _ => "furnace",
        }
    }

    /// What the input slot becomes, if the output slot has room for it.
    fn smelting(ctx: &TickCtx<'_>, pos: Pos) -> Option<((String, u8), i32)> {
        let (input, _) = ctx.inventory_slot(pos, 0)?;
        let (result, time) = crate::vanilla::recipes::smelt(Self::block(ctx, pos), &input)?;
        let result = format!("minecraft:{result}");
        let count = match ctx.inventory_slot(pos, 2) {
            None => 1,
            Some((held, count))
                if held == result && count < crate::inventory::max_stack_size(&result) =>
            {
                count + 1
            }
            Some(_) => return None,
        };
        Some(((result, count), time))
    }

    /// Start ticking if there is something to do.
    pub(crate) fn wake(ctx: &mut TickCtx<'_>, pos: Pos) {
        if ctx.world.working.contains_key(&pos) {
            return ctx.start_ticker(pos);
        }
        let Some((_, cook_time)) = Self::smelting(ctx, pos) else {
            return;
        };
        let fuel = ctx.inventory_slot(pos, 1);
        if fuel.is_some_and(|(id, _)| crate::vanilla::recipes::fuel_ticks(&id).is_some()) {
            let timers = Working::Furnace {
                lit: 0,
                cooked: 0,
                cook_time,
            };
            ctx.world.working.insert(pos, timers);
            ctx.start_ticker(pos);
        }
    }

    /// `setItem` on the input slot with another item: cooking starts over.
    fn restart(ctx: &mut TickCtx<'_>, pos: Pos) {
        let time = Self::smelting(ctx, pos).map_or(200, |(_, time)| time);
        if let Some(Working::Furnace {
            cooked, cook_time, ..
        }) = ctx.world.working.get_mut(&pos)
        {
            (*cooked, *cook_time) = (0, time);
        }
    }

    /// The top takes ingredients; the sides and the bottom take fuel.
    fn insert(ctx: &mut TickCtx<'_>, pos: Pos, side: Dir, id: &str, limit: u8) -> Option<u8> {
        let slot = u8::from(side != Dir::Up);
        let held = ctx.inventory_slot(pos, slot);
        if slot == 1 && crate::vanilla::recipes::fuel_ticks(id).is_none() {
            let second_bucket = held.as_ref().is_some_and(|(held, _)| held == "minecraft:bucket");
            if id != "minecraft:bucket" || second_bucket {
                return None;
            }
        }
        let (fresh, count) = match held {
            None => (true, 1),
            Some((held, count)) if held == id && count < limit => (false, count + 1),
            Some(_) => return None,
        };
        ctx.write_slot(pos, slot, Some((id.to_string(), count)));
        if slot == 0 && fresh {
            Self::restart(ctx, pos);
        }
        Self::wake(ctx, pos);
        ctx.poke_container_output(pos);
        Some(slot)
    }

    /// Whether a hopper below may take `slot`: the output, or an empty bucket.
    pub(crate) fn gives(ctx: &TickCtx<'_>, pos: Pos, slot: u8) -> bool {
        let bucket = |(id, _): (String, u8)| {
            matches!(id.as_str(), "minecraft:bucket" | "minecraft:water_bucket")
        };
        slot == 2 || slot == 1 && ctx.inventory_slot(pos, 1).is_some_and(bucket)
    }
}

impl BlockBehaviour for Furnace {
    /// `AbstractFurnaceBlockEntity.serverTick`.
    fn on_block_entity_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let Some(&Working::Furnace {
            mut lit,
            mut cooked,
            mut cook_time,
        }) = ctx.world.working.get(&pos)
        else {
            return;
        };
        let was_lit = lit > 0;
        lit -= i32::from(was_lit);
        let mut changed = false;
        let input = ctx.inventory_slot(pos, 0);
        let fuel = ctx.inventory_slot(pos, 1);
        if lit == 0 && (input.is_none() || fuel.is_none()) {
            cooked = (cooked - 2).clamp(0, cook_time);
        } else if let Some((input, input_count)) = input {
            if let Some((result, time)) = Self::smelting(ctx, pos) {
                if let (0, Some((fuel, count))) = (lit, fuel) {
                    let burns = crate::vanilla::recipes::fuel_ticks(&fuel).unwrap_or(0);
                    lit = if time == 200 { burns } else { burns / 2 };
                    if lit > 0 {
                        let left = match count {
                            1 if fuel == "minecraft:lava_bucket" => {
                                Some(("minecraft:bucket".to_string(), 1))
                            }
                            1 => None,
                            _ => Some((fuel, count - 1)),
                        };
                        ctx.write_slot(pos, 1, left);
                        changed = true;
                    }
                }
                cooked = if lit > 0 { cooked + 1 } else { 0 };
                if lit > 0 && cooked == cook_time {
                    (cooked, cook_time) = (0, time);
                    ctx.write_slot(pos, 2, Some(result));
                    let bucket = |(id, _): (String, u8)| id == "minecraft:bucket";
                    if input == "minecraft:wet_sponge"
                        && ctx.inventory_slot(pos, 1).is_some_and(bucket)
                    {
                        ctx.write_slot(pos, 1, Some(("minecraft:water_bucket".to_string(), 1)));
                    }
                    let left = (input_count > 1).then(|| (input, input_count - 1));
                    ctx.write_slot(pos, 0, left);
                    changed = true;
                }
            } else {
                cooked = 0;
            }
        } else {
            cooked = 0;
        }
        let timers = Working::Furnace {
            lit,
            cooked,
            cook_time,
        };
        ctx.world.working.insert(pos, timers);
        if was_lit != (lit > 0) {
            changed = true;
            ctx.set(pos, if lit > 0 { self.states.on } else { self.states.off });
        }
        if changed {
            ctx.poke_container_output(pos);
        }
        if lit == 0 && cooked == 0 {
            ctx.world.working.remove(&pos);
            Self::wake(ctx, pos);
        }
    }

    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.world.working.remove(&pos);
    }

    fn ticks_as_block_entity(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "furnace"
    }
}

/// `text`, a chiseled bookshelf, holding a book in each slot set in `books`.
pub(crate) fn bookshelf_with(text: &str, books: u8) -> String {
    (0..crate::inventory::SHELF_SLOTS).fold(text.to_string(), |text, slot| {
        let full = books & 1 << slot != 0;
        let key = format!("slot_{slot}_occupied=");
        text.replace(&format!("{key}{}", !full), &format!("{key}{full}"))
    })
}

/// `ChiseledBookShelfBlockEntity.setItem`: books only, one to a slot.
fn insert_book(ctx: &mut TickCtx<'_>, pos: Pos, id: &str) -> Option<u8> {
    let short = id.strip_prefix("minecraft:").unwrap_or(id);
    if short != "book" && !matches!(short.strip_suffix("_book"), Some("written" | "enchanted" | "writable" | "knowledge")) {
        return None;
    }
    let slots = 0..crate::inventory::SHELF_SLOTS as u8;
    let slot = { slots }.find(|&slot| ctx.inventory_slot(pos, slot).is_none())?;
    ctx.write_slot(pos, slot, Some((id.to_string(), 1)));
    container_touched(ctx, pos, crate::inventory::SHELF_SLOTS, slot);
    ctx.poke_container_output(pos);
    Some(slot)
}

/// What a container does about a change to `slot`, before its comparators hear
/// of it. Only furnaces and bookshelves do anything.
fn container_touched(ctx: &mut TickCtx<'_>, pos: Pos, slots: u32, slot: u8) {
    match slots {
        FURNACE_SLOTS => Furnace::wake(ctx, pos),
        // `updateState`: remember the slot, and show which ones are full.
        crate::inventory::SHELF_SLOTS => {
            let Some(inventory) = ctx.inventories.get_mut(&pos) else {
                return;
            };
            inventory.slots = slots;
            inventory.blocked_slots = u16::from(slot) + 1;
            let books = inventory.stacks.iter().filter(|stack| stack.count > 0);
            let books = books.fold(0, |books, stack| books | 1 << stack.slot);
            ctx.world.bump_inv_gen_at(pos);
            let now = ctx.states.descriptor(ctx.world.get(pos)).unwrap_or("");
            if let Some(shown) = ctx.states.get(&bookshelf_with(now, books)) {
                ctx.set(pos, shown);
            }
        }
        _ => {}
    }
}

/// Someone else rewrote a furnace's or bookshelf's contents; `before` is what
/// it held. Does nothing until the block has its behaviour.
pub(crate) fn contents_replaced(
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    before: &crate::inventory::Inventory,
) {
    let registered = ctx.behaviours.is_some_and(|table| table.get(ctx.world.get(pos)).is_some());
    let Some(now) = ctx.inventories.get(&pos).filter(|_| registered) else {
        return;
    };
    let (slots, kept) = (now.slots, now.blocked_slots);
    let changed: Vec<u8> = (0..slots as u8)
        .filter(|&slot| {
            let item = |of: &crate::inventory::Inventory| {
                let stack = of.stacks.iter().find(|s| s.slot == slot && s.count > 0);
                stack.map(|stack| stack.id.clone())
            };
            item(before) != item(now)
        })
        .collect();
    if slots == FURNACE_SLOTS {
        if changed.contains(&0) {
            Furnace::restart(ctx, pos);
        }
        Furnace::wake(ctx, pos);
    } else if kept == before.blocked_slots {
        for slot in changed {
            container_touched(ctx, pos, slots, slot);
        }
    }
}

/// Delay in game ticks between a crafter's rising edge and crafting (`CrafterBlock.CRAFTING_TICK_DELAY`).
pub const CRAFTER_DELAY: u64 = 4;

/// Block-entity ticks a crafter shows `crafting=true`, the first of them in the
/// tick it crafts (`CrafterBlock.MAX_CRAFTING_TICKS`).
pub const CRAFTER_CRAFTING_TICKS: u8 = 6;

/// `minecraft:crafter` (`CrafterBlock`): 9-slot auto-crafter with disabled
/// slots, slot-spreading insertion, 4-tick trigger delay, and container/entity
/// output dispensing.
pub struct Crafter<P: PowerSource> {
    /// Front output face parsed from the `orientation` property.
    pub front: Dir,
    /// Current `triggered` property.
    pub triggered: bool,
    /// Current `crafting` property.
    pub crafting: bool,
    /// Four `(triggered, crafting)` states indexed `triggered * 2 + crafting`.
    pub states: [StateId; 4],
    /// Power rules.
    pub power: P,
}

impl<P: PowerSource> BlockBehaviour for Crafter<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let powered = self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos);
        if powered && !self.triggered {
            ctx.schedule(pos, CRAFTER_DELAY, TickPriority::Normal);
            ctx.set_shape_only(pos, self.states[2 + usize::from(self.crafting)]);
        } else if !powered && self.triggered {
            ctx.set_shape_only(pos, self.states[0]);
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let grid: [Option<(String, u8)>; 9] =
            std::array::from_fn(|slot| ctx.inventory_slot(pos, slot as u8));
        let items = std::array::from_fn(|slot| grid[slot].as_ref().map(|(id, _)| id.as_str()));
        let Some((made, count)) = crate::vanilla::recipes::craft(&items) else {
            return;
        };
        let left = CRAFTER_CRAFTING_TICKS;
        ctx.world.working.insert(pos, Working::Crafter { left });
        ctx.start_ticker(pos);
        ctx.set_shape_only(pos, self.states[usize::from(self.triggered) * 2 + 1]);

        // Output into the container (or container cart) in front; eject leftovers.
        let front = pos.offset(self.front);
        let mut remaining = count;
        if let Some(segments) = self.power.container_segments(ctx.world, front) {
            let side = self.front.opposite();
            while remaining > 0
                && segments.iter().any(|&(seg, slots)| {
                    insert_one(ctx, &self.power, None, seg, slots, side, &made).is_some()
                })
            {
                remaining -= 1;
            }
        } else {
            let center = [front.x, front.y, front.z].map(|c| f64::from(c) + 0.5);
            if let Some(cart) = ctx.cart_container_at(center) {
                while remaining > 0 && cart_insert_one(ctx, &self.power, cart, &made).is_some() {
                    remaining -= 1;
                }
            }
        }
        if remaining > 0 {
            let thrown = spawn_dispensed_item(ctx, pos, self.front, &made);
            let items = &mut ctx.item_entities.items;
            if let Some(entity) = items.iter_mut().rfind(|entity| entity.id == thrown) {
                entity.item.1 = remaining;
            }
        }

        // One of each ingredient, all in one `setChanged`.
        for (slot, entry) in grid.into_iter().enumerate() {
            if let Some((id, count)) = entry {
                ctx.write_slot(pos, slot as u8, (count > 1).then_some((id, count - 1)));
            }
        }
        ctx.poke_container_output(pos);
    }

    /// `CrafterBlockEntity.serverTick`: stop showing the craft.
    fn on_block_entity_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let Some(Working::Crafter { left }) = ctx.world.working.get_mut(&pos) else {
            return;
        };
        *left -= 1;
        if *left == 0 {
            ctx.world.working.remove(&pos);
            ctx.set(pos, self.states[usize::from(self.triggered) * 2]);
        }
    }

    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.world.working.remove(&pos);
    }

    fn name(&self) -> &'static str {
        "crafter"
    }
}

/// `minecraft:tnt` (`TntBlock`): ignites into a primed-TNT entity (`fuse=80`)
/// when placed next to or notified by a redstone signal.
pub struct Tnt<P: PowerSource> {
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> Tnt<P> {
    fn check_ignite(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos) {
            ctx.set(pos, StateId::AIR);
            ctx.vibrate(pos, crate::sculk::OPENS);
            Self::light(ctx, pos);
        }
    }

    /// `new PrimedTnt(level, x + 0.5, y, z + 0.5, null)`.
    fn light(ctx: &mut TickCtx<'_>, pos: Pos) {
        let vel = crate::explosion::ignition_hop(ctx.item_entities.rng.as_mut());
        ctx.item_entities
            .pending_spawns
            .push(crate::entity::PendingSpawn::IgnitedTnt {
                pos: [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                ],
                vel,
                fuse: 80,
            });
    }
}

impl<P: PowerSource> BlockBehaviour for Tnt<P> {
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.check_ignite(ctx, pos);
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        self.check_ignite(ctx, pos);
    }

    fn name(&self) -> &'static str {
        "tnt"
    }
}

/// Eject one item out of the dispenser's face as an item entity, returning its
/// entity id.
///
/// `DefaultDispenseItemBehavior.spawnItem`, speed multiplier 6. Position: 0.7
/// blocks out of the face (0.125 down for vertical facings, 0.15625 for
/// horizontal). Velocity: speed `0.2 + 0.1 * nextDouble()` along the facing, a
/// constant upward 0.2 mean, and `triangle(_, 0.0172275 * 6)` noise on every
/// component. Without a seeded rng the engine uses the distribution means
/// (speed 0.25, no noise) — what the conformance goldens' tolerance compares
/// against.
fn spawn_dispensed_item(ctx: &mut TickCtx<'_>, pos: Pos, facing: Dir, id: &str) -> u32 {
    let (dx, dy, dz) = facing.delta();
    let vertical = dy != 0;
    let x = f64::from(pos.x) + 0.5 + 0.7 * f64::from(dx);
    let y = f64::from(pos.y) + 0.5 + 0.7 * f64::from(dy) - if vertical { 0.125 } else { 0.15625 };
    let z = f64::from(pos.z) + 0.5 + 0.7 * f64::from(dz);
    let vel = if let Some(rng) = ctx.item_entities.rng.as_mut() {
        let speed = rng.next_double() * 0.1 + 0.2;
        let dev = 0.0172275 * 6.0;
        [
            rng.triangle(f64::from(dx) * speed, dev),
            rng.triangle(0.2, dev),
            rng.triangle(f64::from(dz) * speed, dev),
        ]
    } else {
        [f64::from(dx) * 0.25, 0.2, f64::from(dz) * 0.25]
    };
    ctx.item_entities
        .spawn((id.to_string(), 1), [x, y, z], vel, 10)
}

/// `DefaultDispenseItemBehavior.consumeWithRemainder`: shrink the dispensed
/// stack by one and put `remainder` where vanilla puts it.
///
/// Two cases, both measured in `bucket_pickup.json` tick 13. With the stack down
/// to nothing the remainder simply *replaces* it in the same slot (lanes z=0 to
/// z=8: slot 4 goes `1x bucket` → `1x powder_snow_bucket`). With items left
/// over, `addToInventoryOrDispense` runs `DispenserBlockEntity.insertItem`,
/// which scans slots in index order for the first that is empty or already
/// holds the same item — lane z=10 keeps `1x bucket` in slot 4 and the
/// `powder_snow_bucket` lands in **slot 0**. If nothing takes it, it is ejected.
fn consume_with_remainder(
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    slot: u8,
    id: &str,
    count: u8,
    remainder: &str,
    facing: Dir,
) {
    let remaining = count - 1;
    if remaining == 0 {
        ctx.set_inventory_slot(pos, slot, Some((remainder.to_string(), 1)));
        return;
    }
    ctx.set_inventory_slot(pos, slot, Some((id.to_string(), remaining)));
    let slots = ctx.inventories.get(&pos).map(|inv| inv.slots).unwrap_or(0);
    for target in 0..u8::try_from(slots).unwrap_or(u8::MAX) {
        match ctx.inventory_slot(pos, target) {
            None => {
                ctx.set_inventory_slot(pos, target, Some((remainder.to_string(), 1)));
                return;
            }
            Some((existing, held)) if existing == remainder && held < MERGE_LIMIT => {
                ctx.set_inventory_slot(pos, target, Some((existing, held + 1)));
                return;
            }
            Some(_) => continue,
        }
    }
    // Full: `addToInventoryOrDispense` ejects the remainder instead.
    spawn_dispensed_item(ctx, pos, facing, remainder);
}

/// A `facing=` property value.
fn dir_name(dir: Dir) -> &'static str {
    match dir {
        Dir::Down => "down",
        Dir::Up => "up",
        Dir::North => "north",
        Dir::South => "south",
        Dir::West => "west",
        Dir::East => "east",
    }
}

/// A button.
///
/// `ButtonBlock.press`: power on (loudly), schedule `ticksToStayPressed` —
/// 20 game ticks for stone, 30 for wood (`BlockSetType`) — and unpower when
/// the tick fires. Powers everything weakly and its attached block strongly.
pub struct Button<P: PowerSource> {
    /// Whether this state is pressed.
    pub powered: bool,
    /// Unpressed/pressed states.
    pub states: StatePair,
    /// 20 for stone, 30 for wood.
    pub duration: u64,
    /// The direction from the button to its support block (floor → down,
    /// ceiling → up, wall → behind the facing).
    pub attached: Dir,
    /// Whether arrows can activate and hold this button (true for wooden buttons).
    pub wooden: bool,
    /// Exact local collision/outline shape of this button state for arrow checks.
    pub shape: ([f64; 3], [f64; 3]),
    /// How power is read (unused today; kept for parity with siblings).
    pub power: P,
}

impl<P: PowerSource> Button<P> {
    /// `ButtonBlock.updateNeighbours`: `updateNeighborsAt(pos)` **and**
    /// `updateNeighborsAt(pos.relative(getConnectedDirection(state).getOpposite()))`
    /// — the second is the support block, and without it a button strongly
    /// powers its support and nothing on the far side of that block ever hears
    /// about it. That is the whole difference between a working button and an
    /// inert one; `LeverBlock` does exactly the same pair.
    fn update_neighbours(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.update_neighbors_at(pos);
        ctx.update_neighbors_at(pos.offset(self.attached));
    }

    /// `ButtonBlock.checkPressed`: whether any live arrow overlaps this wooden
    /// button's shape.
    fn pressed_by_arrow(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        if !self.wooden || ctx.item_entities.arrow_aabbs.is_empty() {
            return false;
        }
        let fx = f64::from(pos.x);
        let fy = f64::from(pos.y);
        let fz = f64::from(pos.z);
        let min = [self.shape.0[0] + fx, self.shape.0[1] + fy, self.shape.0[2] + fz];
        let max = [self.shape.1[0] + fx, self.shape.1[1] + fy, self.shape.1[2] + fz];
        ctx.item_entities.arrow_aabbs.iter().any(|&(emin, emax)| {
            emin[0] < max[0]
                && emax[0] > min[0]
                && emin[1] < max[1]
                && emax[1] > min[1]
                && emin[2] < max[2]
                && emax[2] > min[2]
        })
    }
}

impl<P: PowerSource> BlockBehaviour for Button<P> {
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.powered {
            return; // pressing a pressed button does nothing
        }
        ctx.set(pos, self.states.get(true));
        self.update_neighbours(ctx, pos);
        ctx.schedule(pos, self.duration, TickPriority::Normal);
        ctx.vibrate(pos, crate::sculk::OPENS);
    }

    fn on_entity_inside(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if !self.powered && self.pressed_by_arrow(ctx, pos) {
            ctx.set(pos, self.states.get(true));
            self.update_neighbours(ctx, pos);
            ctx.schedule(pos, self.duration, TickPriority::Normal);
            ctx.vibrate(pos, crate::sculk::OPENS);
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.powered {
            if self.pressed_by_arrow(ctx, pos) {
                ctx.schedule(pos, self.duration, TickPriority::Normal);
                return;
            }
            ctx.set(pos, self.states.get(false));
            self.update_neighbours(ctx, pos);
            ctx.vibrate(pos, crate::sculk::CLOSES);
        }
    }

    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if from != self.attached {
            return;
        }
        if !self.power.holds_attachment(ctx, pos.offset(self.attached), self.attached.opposite()) {
            ctx.drop_unsupported(pos);
        }
    }

    /// `ButtonBlock.affectNeighborsAfterRemoval`: a pressed button lets go.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.powered {
            self.update_neighbours(ctx, pos);
        }
    }

    fn name(&self) -> &'static str {
        "button"
    }
}

/// A `minecraft:bell` block (`BellBlock.neighborChanged`).
///
/// Updates its `powered` property synchronously with `hasNeighborSignal` so
/// observers watching the bell pulse whenever its redstone power state flips.
pub struct Bell<P: PowerSource> {
    /// Whether this state is currently powered.
    pub powered: bool,
    /// Unpowered/powered state pair.
    pub states: StatePair,
    /// How redstone signals are read.
    pub power: P,
}

impl<P: PowerSource> BlockBehaviour for Bell<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let signal = self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos);
        if signal != self.powered {
            ctx.set(pos, self.states.get(signal));
        }
    }

    fn name(&self) -> &'static str {
        "bell"
    }
}

/// Ticks a redstone lamp waits before going dark; turning on is immediate.
pub const LAMP_OFF_DELAY: u64 = 4;

/// A redstone lamp.
pub struct Lamp<P: PowerSource> {
    /// Whether this state is lit.
    pub lit: bool,
    /// Unlit/lit states.
    pub states: StatePair,
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> Lamp<P> {
    #[inline]
    fn has_signal(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos)
    }
}

impl<P: PowerSource> BlockBehaviour for Lamp<P> {
    /// `RedstoneLampBlock.neighborChanged`: light immediately, dim after a
    /// 4-tick recheck.
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        if self.lit && !crate::diagnostics::tracing() && ctx.ticks.is_pending(pos) {
            return;
        }
        let signal = self.has_signal(ctx, pos);
        if signal && !self.lit {
            // Vanilla writes with flag 2: no neighbourChanged callbacks, but
            // observers watching the lamp still receive the shape update.
            ctx.set_shape_only(pos, self.states.get(true));
        } else if !signal && self.lit {
            ctx.schedule(pos, LAMP_OFF_DELAY, TickPriority::Normal);
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.lit && !self.has_signal(ctx, pos) {
            ctx.set_shape_only(pos, self.states.get(false));
        }
    }

    fn name(&self) -> &'static str {
        "redstone_lamp"
    }
}

/// `minecraft:ice`, for the one thing it does on its own: melt.
///
/// `IceBlock.randomTick` melts when the light level clears 11. There is no
/// light engine here, so eligibility is assumed — gametest platforms are lit
/// and that is the world this runs; a deliberately dark build would diverge,
/// and this comment is where that approximation is written down. Melting in
/// the overworld leaves a water source.
pub struct Ice {
    /// `minecraft:water[level=0]`.
    pub water: StateId,
}

impl BlockBehaviour for Ice {
    fn on_random_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.set(pos, self.water);
    }

    fn ticks_randomly(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "ice"
    }
}

/// An impulse `minecraft:command_block`.
///
/// `CommandBlock.neighborChanged`, shape only: on a rising edge of neighbour
/// signal it schedules a 1-tick delay, and on that tick runs its program —
/// the [`CommandProgram`](crate::behaviour::CommandProgram) subset resolved
/// at load. A block whose command is outside that subset (summon, data,
/// queries) powers on and runs nothing, which is also what an unparseable
/// command does in game. Chain and repeating blocks are not modelled.
pub struct CommandBlock<P: PowerSource> {
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> CommandBlock<P> {
    #[inline]
    fn has_signal(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos)
    }
}

impl<P: PowerSource> BlockBehaviour for CommandBlock<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let powered = self.has_signal(ctx, pos);
        let was = ctx.command_powered.insert(pos, powered).unwrap_or(false);
        if powered && !was {
            ctx.schedule(pos, 1, TickPriority::Normal);
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let Some(program) = ctx.commands.get(&pos).copied() else {
            return;
        };
        match program {
            crate::behaviour::CommandProgram::SetBlock { offset, state } => {
                let target = Pos::new(pos.x + offset.0, pos.y + offset.1, pos.z + offset.2);
                ctx.set(target, state);
            }
            crate::behaviour::CommandProgram::Fill { a, b, state } => {
                for x in a.0.min(b.0)..=a.0.max(b.0) {
                    for y in a.1.min(b.1)..=a.1.max(b.1) {
                        for z in a.2.min(b.2)..=a.2.max(b.2) {
                            ctx.set(Pos::new(pos.x + x, pos.y + y, pos.z + z), state);
                        }
                    }
                }
            }
            crate::behaviour::CommandProgram::Summon { kind, offset, fuse } => {
                // A command block executes at its centre; the spawn queues
                // and materialises before the next entity pass.
                let at = [
                    f64::from(pos.x) + 0.5 + offset[0],
                    f64::from(pos.y) + 0.5 + offset[1],
                    f64::from(pos.z) + 0.5 + offset[2],
                ];
                let spawn = match kind {
                    "minecraft:tnt" => crate::entity::PendingSpawn::Tnt {
                        pos: at,
                        fuse: fuse.unwrap_or(80),
                    },
                    k if k.ends_with("_minecart") || k == "minecraft:minecart" => {
                        crate::entity::PendingSpawn::Minecart { kind, pos: at }
                    }
                    _ => crate::entity::PendingSpawn::Body { kind, pos: at },
                };
                ctx.item_entities.pending_spawns.push(spawn);
            }
            crate::behaviour::CommandProgram::RetypeNearestItem { radius, item } => {
                // Nearest live item entity within `radius` of the block
                // centre; `limit=1` semantics. Distance is euclidean, like
                // the selector's.
                let centre = [
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                ];
                let mut best: Option<(usize, f64)> = None;
                for (index, entity) in ctx.item_entities.items.iter().enumerate() {
                    if entity.removed {
                        continue;
                    }
                    let d2 = (entity.pos[0] - centre[0]).powi(2)
                        + (entity.pos[1] - centre[1]).powi(2)
                        + (entity.pos[2] - centre[2]).powi(2);
                    if d2 <= radius * radius && best.is_none_or(|(_, b)| d2 < b) {
                        best = Some((index, d2));
                    }
                }
                if let Some((index, _)) = best {
                    ctx.item_entities.items[index].item.0 = item.to_string();
                }
            }
        }
    }

    fn name(&self) -> &'static str {
        "command_block"
    }
}

/// A gametest `minecraft:test_block` in `accept` mode.
///
/// Vanilla's accept block notifies its test instance the moment any neighbour
/// signal reaches it. A headless engine has no test instance to notify, so
/// the fact is recorded as a state change instead: the block latches to an
/// engine-internal `fired=true` variant on its first signal, which lands in
/// the recorded change log — exactly where a harness can assert on it. It
/// never unlatches; an accept condition met once is met.
pub struct TestAccept<P: PowerSource> {
    /// The `fired=true` variant this latches to.
    pub fired: StateId,
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> TestAccept<P> {
    #[inline]
    fn has_signal(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos)
    }
}

impl<P: PowerSource> BlockBehaviour for TestAccept<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        if self.has_signal(ctx, pos) {
            ctx.set_quiet(pos, self.fired);
        }
    }

    fn name(&self) -> &'static str {
        "test_block"
    }
}

/// The three horizontal attachment rules of FenceBlock and IronBarsBlock.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrossKind {
    WoodenFence,
    NetherFence,
    Pane,
}

pub(crate) trait CrossWorld: crate::fluid::FluidWorld {
    fn connects(&self, kind: CrossKind, state: StateId, face: Dir) -> bool;
}

/// Fence and pane updates only recompute the side notified by updateShape.
/// This matters when a piston leaves another side temporarily unsupported.
pub(crate) struct CrossCollision<R: CrossWorld> {
    pub kind: CrossKind,
    pub sides: [bool; 4],
    pub toggled: [Option<StateId>; 4],
    pub waterlogged: bool,
    pub rules: R,
}

impl<R: CrossWorld> BlockBehaviour for CrossCollision<R> {
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if self.waterlogged {
            crate::fluid::schedule_fluid(ctx, pos);
        }
        let Some(i) = crate::wall::SIDES.iter().position(|&d| d == from) else {
            return;
        };
        let neighbor = ctx.world.get(pos.offset(from));
        if self.rules.connects(self.kind, neighbor, from.opposite()) != self.sides[i] {
            if let Some(state) = self.toggled[i] {
                ctx.set_shape_only(pos, state);
            }
        }
    }

    fn on_fluid_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.waterlogged {
            crate::fluid::spread(&self.rules, ctx, pos, crate::fluid::WaterKind::Source);
        }
    }

    fn name(&self) -> &'static str {
        match self.kind {
            CrossKind::Pane => "pane",
            _ => "fence",
        }
    }
}

/// `SnowyBlock` (`grass_block`, `mycelium`, `podzol`): `updateShape` checks
/// `direction == Direction.UP` and sets `snowy = neighborState.is(BlockTags.SNOW)`
/// (`minecraft:snow`, `minecraft:snow_block`, `minecraft:powder_snow`).
pub struct SnowyBlock {
    /// State with `snowy=false`.
    pub snowy_false: StateId,
    /// State with `snowy=true`.
    pub snowy_true: StateId,
}

impl BlockBehaviour for SnowyBlock {
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if from != Dir::Up {
            return;
        }
        let above = ctx.world.get(pos.offset(Dir::Up));
        let snowy = ctx.states.descriptor(above).is_some_and(|d| {
            let name = d.split('[').next().unwrap_or(d);
            matches!(
                name,
                "minecraft:snow" | "minecraft:snow_block" | "minecraft:powder_snow"
            )
        });
        let target = if snowy {
            self.snowy_true
        } else {
            self.snowy_false
        };
        if ctx.world.get(pos) != target {
            ctx.set_shape_only(pos, target);
        }
    }

    fn name(&self) -> &'static str {
        "snowy_block"
    }
}

/// The frequency of something that opens or turns on, or the reverse.
fn opens(on: bool) -> u8 {
    if on { crate::sculk::OPENS } else { crate::sculk::CLOSES }
}

/// What moves a door, trapdoor or gate.
#[derive(Clone, Copy, PartialEq)]
enum Mover {
    Hand,
    Power,
}

/// Write a door, trapdoor or gate quietly. If it swings it makes a sound, whose
/// pitch is a draw, and a sculk sensor hears it. The second half of a door does
/// neither. Doors and trapdoors moved by power do both before the write.
fn swing(ctx: &mut TickCtx<'_>, pos: Pos, state: StateId, mover: Mover) {
    let listened = ctx.behaviours.is_some_and(|table| table.any_listeners);
    if !listened && ctx.item_entities.rng.is_none() {
        ctx.set_shape_only(pos, state);
        return;
    }
    let states = ctx.states;
    let read = |id: StateId| {
        states.descriptor(id).map(|text| (crate::state::block_name(text), text.contains("open=true")))
    };
    let (Some((_, was)), Some((name, now))) = (read(ctx.world.get(pos)), read(state)) else {
        ctx.set_shape_only(pos, state);
        return;
    };
    let second = name.ends_with("_door")
        && [Dir::Up, Dir::Down].iter().any(|&dir| {
            read(ctx.world.get(pos.offset(dir))) == Some((name, now))
        });
    let swings = was != now && !second;
    let sound_first = mover == Mover::Power && name.ends_with("door");
    if !sound_first {
        ctx.set_shape_only(pos, state);
    }
    if swings {
        ctx.draw_sound_pitch();
        ctx.vibrate(pos, opens(now));
    }
    if sound_first {
        ctx.set_shape_only(pos, state);
    }
}

/// A trapdoor — any wood variant or iron.
///
/// `TrapDoorBlock.neighborChanged`, from bytecode: `hasNeighborSignal` (plain —
/// no quasi-connectivity), and when the signal differs from `powered`, one
/// flag-2 write lands `open = powered = signal`. The bytecode's inner
/// `open != signal` check only gates the sound: whenever `powered` flips, the
/// final state always has both properties equal to the signal. A hand-opened
/// unpowered trapdoor is therefore left alone until power actually changes.
pub struct Trapdoor<P: PowerSource> {
    /// Whether this state is powered.
    pub powered: bool,
    /// Both-false / both-true states for `(open, powered)`.
    pub states: StatePair,
    /// The state an empty hand leaves: `open` flipped, `powered` kept. `None`
    /// for what no hand opens, such as iron.
    pub by_hand: Option<StateId>,
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> Trapdoor<P> {
    #[inline]
    fn has_signal(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos)
    }
}

impl<P: PowerSource> BlockBehaviour for Trapdoor<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let signal = self.has_signal(ctx, pos);
        if signal != self.powered {
            // Flag 2 preserves shape notifications, including the observer
            // watching this trapdoor in the horizontal plot-door fixture.
            swing(ctx, pos, self.states.get(signal), Mover::Power);
        }
    }

    /// `TrapDoorBlock` / `FenceGateBlock.useWithoutItem`: flags 10, a quiet
    /// write. A gate also turns to face away from the player, who has no
    /// direction here.
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if let Some(state) = self.by_hand {
            swing(ctx, pos, state, Mover::Hand);
        }
    }

    fn name(&self) -> &'static str {
        "trapdoor"
    }
}

/// Waterlogged trapdoor (`waterlogged=true`): reacts to redstone power identically
/// to [`Trapdoor`], and also schedules/runs source-water spread on shape updates
/// and fluid ticks (`TrapDoorBlock.updateShape` + `SimpleWaterloggedBlock`).
pub(crate) struct WaterloggedTrapdoor<P: PowerSource + crate::fluid::FluidWorld> {
    pub powered: bool,
    pub states: StatePair,
    /// See [`Trapdoor::by_hand`].
    pub by_hand: Option<StateId>,
    pub rules: P,
}

impl<P: PowerSource + crate::fluid::FluidWorld> BlockBehaviour for WaterloggedTrapdoor<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let signal = self
            .rules
            .has_neighbor_signal(ctx.world, ctx.comparator_out, pos);
        if signal != self.powered {
            swing(ctx, pos, self.states.get(signal), Mover::Power);
            crate::fluid::schedule_fluid(ctx, pos);
        }
    }

    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if let Some(state) = self.by_hand {
            swing(ctx, pos, state, Mover::Hand);
            crate::fluid::schedule_fluid(ctx, pos);
        }
    }

    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        crate::fluid::schedule_fluid(ctx, pos);
    }

    fn on_fluid_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        crate::fluid::spread(&self.rules, ctx, pos, crate::fluid::WaterKind::Source);
    }

    fn name(&self) -> &'static str {
        "trapdoor"
    }
}

/// A copper bulb — a latch wearing a building block's shape.
///
/// `powered` tracks the neighbour signal, but `lit` toggles only on the
/// *rising* edge of it, so a bulb is a T flip-flop that a comparator reads as
/// 15 or 0. That is why it cannot be waved through as decoration: a build that
/// treats one as inert loses a memory cell, and modern doors use them as such.
///
/// `CopperBulbBlock.checkAndFlip` writes with flag 3, i.e. it notifies its
/// neighbours — unlike a door or trapdoor, which write quietly.
pub struct CopperBulb<P: PowerSource> {
    /// Whether this state is lit.
    pub lit: bool,
    /// Whether this state is powered.
    pub powered: bool,
    /// The four `(lit, powered)` states, indexed `lit * 2 + powered`.
    pub states: [StateId; 4],
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> CopperBulb<P> {
    fn check_and_flip(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let powered = self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos);
        if powered == self.powered {
            return;
        }
        // Losing power leaves the light where it is; only gaining it toggles.
        let lit = if powered { !self.lit } else { self.lit };
        ctx.set(
            pos,
            self.states[usize::from(lit) * 2 + usize::from(powered)],
        );
    }
}

impl<P: PowerSource> BlockBehaviour for CopperBulb<P> {
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        self.check_and_flip(ctx, pos);
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        self.check_and_flip(ctx, pos);
    }

    fn name(&self) -> &'static str {
        "copper_bulb"
    }
}

/// A door: two blocks that open and close as one.
///
/// `DoorBlock.neighborChanged` reads the signal at **both** halves and unions
/// them, which is the whole reason this cannot reuse [`Trapdoor`] — a door
/// powered only at the foot still opens at the head. Each half sees its own
/// update and recomputes the same union, so no half ever writes the other.
///
/// Vanilla additionally ignores an update whose source is another block of the
/// same door type. That guard only suppresses the open/close sound: a sibling
/// half changing state does not alter either half's neighbour signal, so the
/// `powered != self.powered` test below already makes such an update a no-op.
///
/// A door is `PushReaction.DESTROY`, captured (`door_push.json`, five lanes at
/// once): a piston reaching either half **breaks** it rather than carrying it,
/// and the untouched half breaks too, because a half cannot survive without its
/// partner. Oak and iron behave identically, a sticky piston therefore has
/// nothing left to pull back, and a slime array moving both halves together
/// destroys them just the same. The push-reaction half of that lives in
/// [`crate::vanilla`]'s `destroyed_by_push`; the partner rule is
/// [`Door::on_shape_update`] below.
///
/// Note that `_trapdoor` does not end with `_door`, so trapdoors are untouched
/// by either rule — they are movable, which `trapdoor_push.json` pins.
pub struct Door<P: PowerSource> {
    /// Whether this state is powered.
    pub powered: bool,
    /// Toward the other half: up from a lower half, down from an upper.
    pub other_half: Dir,
    /// Both-false / both-true states for `(open, powered)`.
    pub states: StatePair,
    /// How power is read.
    pub power: P,
    /// The states an empty hand leaves in this half and in the other one, or
    /// `None` for a door no hand opens.
    pub by_hand: Option<[StateId; 2]>,
    /// Every state that counts as this door's other half — the same door block
    /// in the opposite `half` — paired with the corresponding mirrored state of
    /// *this* half (`DoorBlock.updateShape` copies `open`/`powered`/`facing`/
    /// `hinge` from the partner half).
    pub partner: std::sync::Arc<[(StateId, StateId)]>,
}

impl<P: PowerSource> Door<P> {
    #[inline]
    fn signal_at(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        self.power.has_neighbor_signal(ctx.world, ctx.comparator_out, pos)
    }
}

impl<P: PowerSource> BlockBehaviour for Door<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let signal = self.signal_at(ctx, pos) || self.signal_at(ctx, pos.offset(self.other_half));
        if signal != self.powered {
            swing(ctx, pos, self.states.get(signal), Mover::Power);
        }
    }

    /// `DoorBlock.useWithoutItem`: flags 10 on this half. The other half copies
    /// it from the shape update that follows.
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if let Some([own, other]) = self.by_hand {
            swing(ctx, pos, own, Mover::Hand);
            let partner = pos.offset(self.other_half);
            let partner_state = ctx.world.get(partner);
            if self.partner.iter().any(|&(p, _)| p == partner_state) {
                ctx.set_shape_only(partner, other);
            }
        }
    }

    /// `DoorBlock.updateShape`: an update arriving from where the other half
    /// should be, finding anything that is not the other half, returns AIR;
    /// otherwise mirrors the partner half's properties (`open`, `powered`,
    /// `facing`, `hinge`) onto this half.
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if from != self.other_half {
            return;
        }
        let neighbour = ctx.world.get(pos.offset(self.other_half));
        match self.partner.iter().find(|&&(p, _)| p == neighbour) {
            None => ctx.set(pos, StateId::AIR),
            Some(&(_, mirrored)) => {
                if mirrored != ctx.world.get(pos) {
                    ctx.set_shape_only(pos, mirrored);
                }
            }
        }
    }

    fn name(&self) -> &'static str {
        "door"
    }
}

/// A candle (`minecraft:candle` and the 16 dyed variants).
///
/// Extinguished (`lit=true -> lit=false`) by wind-charge bursts
/// (`AbstractCandleBlock.onExplosionHit`) and empty-hand clicks
/// (`CandleBlock.useWithoutItem`).
pub struct Candle {
    /// Target `lit=false` state when currently lit, or `None` if already unlit.
    pub extinguish: Option<StateId>,
}

impl BlockBehaviour for Candle {
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if let Some(unlit) = self.extinguish {
            ctx.set(pos, unlit);
        }
    }

    fn name(&self) -> &'static str {
        "candle"
    }
}

/// Ticks between a pressure plate's presence rechecks.
pub const PLATE_RECHECK: u64 = 20;

/// A pressure plate. Wooden plates sense every entity — items included, which
/// is what makes an item-on-plate capture deterministic; stone plates sense
/// only living entities, so items never trigger them here.
pub struct PressurePlate<P: PowerSource> {
    /// Whether this state is pressed.
    pub powered: bool,
    /// Unpressed/pressed states.
    pub states: StatePair,
    /// Whether items press it (wooden yes, stone no).
    pub senses_items: bool,
    /// How power is read (parity).
    pub power: P,
}

impl<P: PowerSource> PressurePlate<P> {
    fn pressed_by_item(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        // BasePressurePlateBlock.TOUCH_AABB: the plate cell inset by a pixel.
        let min = [
            f64::from(pos.x) + 0.0625,
            f64::from(pos.y),
            f64::from(pos.z) + 0.0625,
        ];
        let max = [
            f64::from(pos.x) + 0.9375,
            f64::from(pos.y) + 0.25,
            f64::from(pos.z) + 0.9375,
        ];
        let hit = |emin: [f64; 3], emax: [f64; 3]| {
            emin[0] < max[0]
                && emax[0] > min[0]
                && emin[1] < max[1]
                && emax[1] > min[1]
                && emin[2] < max[2]
                && emax[2] > min[2]
        };
        if self.senses_items
            && (ctx.item_entities.items.iter().any(|item| {
                if item.removed {
                    return false;
                }
                let (emin, emax) = crate::entity::item_aabb(item.pos);
                hit(emin, emax)
            }) || ctx
                .item_entities
                .arrow_aabbs
                .iter()
                .any(|&(emin, emax)| hit(emin, emax)))
        {
            return true;
        }
        // The entity side. Wooden plates (`Sensitivity.EVERYTHING`) press
        // under any entity; stone (`Sensitivity.MOBS`) under living ones
        // only, including mounted mobs. Passenger-only kinds are all living
        // and have no summonable health row. Boats, fireballs and carts do
        // not count as living even when they have a living passenger.
        ctx.item_entities.others.iter().any(|body| {
            let living = crate::entity::mob_health(&body.kind).is_some()
                || crate::entity::entity_behaviour(&body.kind)
                    .is_some_and(|b| b.motion() == crate::entity_kind::EntityMotion::Passenger);
            (self.senses_items || living) && hit(body.min, body.max)
        })
    }
}

impl<P: PowerSource> BlockBehaviour for PressurePlate<P> {
    /// `entityInside`: press and start the recheck cadence.
    fn on_entity_inside(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if !self.powered && self.pressed_by_item(ctx, pos) {
            write_plate(ctx, pos, self.states.get(true));
            ctx.vibrate(pos, crate::sculk::OPENS);
            ctx.schedule(pos, PLATE_RECHECK, TickPriority::Normal);
        }
    }

    /// `tick`: still pressed → check again in 20; empty → release.
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if !self.powered {
            return;
        }
        if self.pressed_by_item(ctx, pos) {
            ctx.schedule(pos, PLATE_RECHECK, TickPriority::Normal);
        } else {
            write_plate(ctx, pos, self.states.get(false));
            ctx.vibrate(pos, crate::sculk::CLOSES);
        }
    }

    /// `BasePressurePlateBlock.affectNeighborsAfterRemoval`.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.powered {
            ctx.update_neighbors_at(pos);
            ctx.update_neighbors_at(pos.offset(crate::pos::Dir::Down));
        }
    }

    fn name(&self) -> &'static str {
        "pressure_plate"
    }
}

/// `BasePressurePlateBlock.checkPressed`'s write, which is **not** a flag-3
/// `setBlock` — and getting that wrong silently disconnects half of what a plate
/// can drive.
///
/// The bytecode is `Level.setBlock(pos, newState, 2)` followed by
/// `updateNeighbours(level, pos)`, and `updateNeighbours` is two calls:
/// `updateNeighborsAt(pos)` **and** `updateNeighborsAt(pos.below())`. The second
/// one is load bearing for the same reason the detector rail's is (see
/// [`DetectorRail`]): `getDirectSignal` answers for `Direction.UP` alone, so a
/// plate *strongly* powers the block it stands on, and anything touching only
/// that block — not the plate — learns about the change by no other route.
/// A flag-3 write reaches the plate's own six neighbours and stops there.
///
/// Captured in `plate_recheck.json`: dust laid beside a plate's support block
/// and nowhere near the plate reads 1 under a pressed light weighted plate and
/// 15 under a pressed oak plate, while the control lane whose support carries
/// plain stone above it stays dark for the whole run. Before this, the engine
/// left all three at zero.
fn write_plate(ctx: &mut TickCtx<'_>, pos: Pos, state: StateId) {
    ctx.set_shape_only(pos, state);
    ctx.update_neighbors_at(pos);
    ctx.update_neighbors_at(pos.offset(crate::pos::Dir::Down));
}

/// `BasePressurePlateBlock.TOUCH_AABB` moved to a cell: the plate inset by a
/// pixel on each horizontal side (14/16 wide, from 1/16 to 15/16) and 4/16
/// tall. Read from `BasePressurePlateBlock`'s static initialiser — the
/// constants there are literally `14.0, 0.5, 14.0, 14.0, 4.0`.
fn touch_aabb(pos: Pos) -> ([f64; 3], [f64; 3]) {
    (
        [
            f64::from(pos.x) + 0.0625,
            f64::from(pos.y),
            f64::from(pos.z) + 0.0625,
        ],
        [
            f64::from(pos.x) + 0.9375,
            f64::from(pos.y) + 0.25,
            f64::from(pos.z) + 0.9375,
        ],
    )
}

/// Ticks between a *weighted* plate's presence rechecks.
///
/// `WeightedPressurePlateBlock.getPressedTime()` returns `10`, overriding
/// `BasePressurePlateBlock`'s `20` — read from the bytecode (`bipush 10`).
pub const WEIGHTED_PLATE_RECHECK: u64 = 10;

/// A weighted pressure plate: `power` counts the entities standing on it.
///
/// `WeightedPressurePlateBlock.getSignalStrength` is
/// `Mth.ceil(min(count, maxWeight) * 15.0f / maxWeight)` over
/// `getEntitiesOfClass(Entity.class, TOUCH_AABB.move(pos))` — **every** entity
/// type counts, items included. Captured in `weighted_plates.json`: a light
/// plate (`maxWeight` 15) under 1, 3 and 5 items reads 1, 3 and 5; a heavy
/// plate (`maxWeight` 150) under 1, 3 and 11 items reads 1, 1 and 2.
pub struct WeightedPlate {
    /// This state's `power`.
    pub power: u8,
    /// `maxWeight`: 15 for the light plate, 150 for the heavy one.
    pub max_weight: u32,
    /// `power=0`..`power=15`, indexed by level.
    pub states: Vec<StateId>,
}

impl WeightedPlate {
    /// The signal this plate should be showing right now.
    fn signal(&self, ctx: &TickCtx<'_>, pos: Pos) -> u8 {
        let (min, max) = touch_aabb(pos);
        let mut count: u32 = 0;
        for item in &ctx.item_entities.items {
            if item.removed {
                continue;
            }
            let (emin, emax) = crate::entity::item_aabb(item.pos);
            if emin[0] < max[0]
                && emax[0] > min[0]
                && emin[1] < max[1]
                && emax[1] > min[1]
                && emin[2] < max[2]
                && emax[2] > min[2]
            {
                count += 1;
            }
        }
        for body in &ctx.item_entities.others {
            if body.intersects(min, max) {
                count += 1;
            }
        }
        for &(emin, emax) in &ctx.item_entities.arrow_aabbs {
            if emin[0] < max[0]
                && emax[0] > min[0]
                && emin[1] < max[1]
                && emax[1] > min[1]
                && emin[2] < max[2]
                && emax[2] > min[2]
            {
                count += 1;
            }
        }
        // Mth.ceil(min(count, maxWeight) * 15.0f / maxWeight), in f32 exactly
        // as vanilla computes it.
        let clamped = count.min(self.max_weight);
        let raw = clamped as f32 * 15.0 / self.max_weight as f32;
        raw.ceil() as u8
    }

    fn apply(&self, ctx: &mut TickCtx<'_>, pos: Pos, signal: u8) {
        if signal == self.power {
            return;
        }
        let Some(&state) = self.states.get(usize::from(signal)) else {
            return;
        };
        write_plate(ctx, pos, state);
    }
}

impl BlockBehaviour for WeightedPlate {
    /// `entityInside`: an unpressed plate notices whatever just arrived and
    /// starts the recheck cadence.
    fn on_entity_inside(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.power != 0 {
            return;
        }
        let signal = self.signal(ctx, pos);
        if signal > 0 {
            self.apply(ctx, pos, signal);
            ctx.schedule(pos, WEIGHTED_PLATE_RECHECK, TickPriority::Normal);
            ctx.vibrate(pos, crate::sculk::OPENS);
        }
    }

    /// `tick`: recount. Still occupied → recheck in ten; empty → release.
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.power == 0 {
            return;
        }
        let signal = self.signal(ctx, pos);
        self.apply(ctx, pos, signal);
        if signal > 0 {
            ctx.schedule(pos, WEIGHTED_PLATE_RECHECK, TickPriority::Normal);
        } else {
            ctx.vibrate(pos, crate::sculk::CLOSES);
        }
    }

    /// `BasePressurePlateBlock.affectNeighborsAfterRemoval`.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.power != 0 {
            ctx.update_neighbors_at(pos);
            ctx.update_neighbors_at(pos.offset(crate::pos::Dir::Down));
        }
    }

    fn name(&self) -> &'static str {
        "weighted_pressure_plate"
    }
}

/// Ticks a detector rail waits before rechecking for a cart.
///
/// `DetectorRailBlock.checkPressed` ends with `level.scheduleTick(pos, this,
/// 20)`. Captured in `detector_rail.json`: the rail powers on tick 13 as the
/// cart arrives and releases on tick 33 — twenty ticks later, *not* when the
/// cart left.
pub const DETECTOR_RAIL_RECHECK: u64 = 20;

/// A detector rail.
///
/// `checkPressed` selects on `AbstractMinecart.class` only, so no other entity
/// powers it, and searches `getSearchBB(pos)` — the cell inset by 0.2 on every
/// side except the bottom: `AABB(x+0.2, y, z+0.2, x+0.8, y+0.8, z+0.8)`, read
/// from the bytecode's five `0.2d` constants.
///
/// It powers like a plate: `getSignal` is 15 in every direction while powered,
/// and `getDirectSignal` is 15 only for `Direction.UP` — that is, it strongly
/// powers the block *below* it. Both captured: `detector_rail.json` lights
/// lamps above, beside and below, and `detector_strong.json` runs dust that
/// touches only the block under the rail and reads 15 there.
pub struct DetectorRail<P: PowerSource> {
    /// Whether this state is powered.
    pub powered: bool,
    /// Unpowered/powered states.
    pub states: StatePair,
    /// The world's power rules — solidity, for the support-pop check.
    pub power: P,
}

impl<P: PowerSource> DetectorRail<P> {
    fn occupied(&self, ctx: &TickCtx<'_>, pos: Pos) -> bool {
        let min = [
            f64::from(pos.x) + 0.2,
            f64::from(pos.y),
            f64::from(pos.z) + 0.2,
        ];
        let max = [
            f64::from(pos.x) + 0.8,
            f64::from(pos.y) + 0.8,
            f64::from(pos.z) + 0.8,
        ];
        ctx.item_entities
            .others
            .iter()
            .any(|body| body.is_minecart && body.intersects(min, max))
    }
}

impl<P: PowerSource> DetectorRail<P> {
    /// `checkPressed`'s write: set the state, then update the neighbours of
    /// **both** the rail and the block under it.
    ///
    /// That second `updateNeighborsAt(pos.below())` is not decoration — it is
    /// the only thing that tells dust sitting beside the rail's floor to
    /// re-read it. Because the rail strongly powers only downward, a component
    /// touching the floor block and not the rail hears about the change by no
    /// other route. `detector_strong.json` fails without it: the rail flips and
    /// the dust two cells away stays dark.
    fn write(&self, ctx: &mut TickCtx<'_>, pos: Pos, powered: bool) {
        ctx.set(pos, self.states.get(powered));
        ctx.update_neighbors_at(pos);
        ctx.update_neighbors_at(pos.offset(crate::pos::Dir::Down));
    }
}

impl<P: PowerSource + 'static> BlockBehaviour for DetectorRail<P> {
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        rail_pops_off(&self.power, ctx, pos, "minecraft:detector_rail");
    }

    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        // DetectorRailBlock.onPlace calls checkPressed. A powered rail
        // moved by a piston can land in an empty cell.
        if !matches!(ctx.item_entities.data_version, Some(4310..)) {
            return;
        }
        if self.powered {
            self.on_scheduled_tick(ctx, pos);
        } else {
            self.on_entity_inside(ctx, pos);
        }
    }

    fn on_entity_inside(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if !self.powered && self.occupied(ctx, pos) {
            self.write(ctx, pos, true);
            ctx.schedule(pos, DETECTOR_RAIL_RECHECK, TickPriority::Normal);
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if !self.powered {
            return;
        }
        if self.occupied(ctx, pos) {
            ctx.schedule(pos, DETECTOR_RAIL_RECHECK, TickPriority::Normal);
        } else {
            self.write(ctx, pos, false);
        }
    }

    fn name(&self) -> &'static str {
        "detector_rail"
    }
}

/// How many pitches a note block cycles through before wrapping.
///
/// `NoteBlock.NOTE` is `IntegerProperty.create("note", 0, 24)`; `cycle` wraps 24
/// back to 0.
pub const NOTE_VALUES: u8 = 25;

/// Vanilla `ComposterBlock.COMPOSTABLES` fill probability table.
pub(crate) fn compost_chance(id: &str) -> Option<f32> {
    let bare = id.strip_prefix("minecraft:").unwrap_or(id);
    match bare {
        "cake" | "pumpkin_pie" => Some(1.0),
        "baked_potato"
        | "bread"
        | "cookie"
        | "flowering_azalea"
        | "hay_block"
        | "nether_wart_block"
        | "pitcher_plant"
        | "torchflower"
        | "warped_wart_block"
        | "brown_mushroom_block"
        | "red_mushroom_block" => Some(0.85),
        "apple"
        | "azalea"
        | "beetroot"
        | "big_dripleaf"
        | "brown_mushroom"
        | "cactus_flower"
        | "carrot"
        | "carved_pumpkin"
        | "closed_eyeblossom"
        | "cocoa_beans"
        | "cornflower"
        | "crimson_fungus"
        | "crimson_roots"
        | "dandelion"
        | "fern"
        | "large_fern"
        | "lilac"
        | "lily_of_the_valley"
        | "lily_pad"
        | "melon"
        | "moss_block"
        | "mushroom_stem"
        | "nether_wart"
        | "open_eyeblossom"
        | "orange_tulip"
        | "oxeye_daisy"
        | "peony"
        | "pink_tulip"
        | "poppy"
        | "potato"
        | "pumpkin"
        | "red_mushroom"
        | "red_tulip"
        | "rose_bush"
        | "sea_pickle"
        | "shroomlight"
        | "spore_blossom"
        | "sunflower"
        | "tall_grass"
        | "warped_fungus"
        | "warped_roots"
        | "wheat"
        | "white_tulip"
        | "wither_rose"
        | "allium"
        | "azure_bluet"
        | "blue_orchid" => Some(0.65),
        "cactus"
        | "dried_kelp_block"
        | "flowering_azalea_leaves"
        | "glow_lichen"
        | "melon_slice"
        | "nether_sprouts"
        | "sugar_cane"
        | "tall_seagrass"
        | "twisting_vines"
        | "vine"
        | "weeping_vines" => Some(0.5),
        "beetroot_seeds"
        | "bush"
        | "dried_kelp"
        | "firefly_bush"
        | "glow_berries"
        | "hanging_roots"
        | "kelp"
        | "leaf_litter"
        | "mangrove_propagule"
        | "melon_seeds"
        | "moss_carpet"
        | "pale_hanging_moss"
        | "pale_moss_carpet"
        | "pink_petals"
        | "pitcher_pod"
        | "pumpkin_seeds"
        | "seagrass"
        | "short_dry_grass"
        | "short_grass"
        | "small_dripleaf"
        | "sweet_berries"
        | "tall_dry_grass"
        | "torchflower_seeds"
        | "wheat_seeds"
        | "wildflowers" => Some(0.3),
        _ if bare.ends_with("_leaves") || bare.ends_with("_sapling") => Some(0.3),
        _ => None,
    }
}

/// A composter (`ComposterBlock`): levels 0..=8, with 20-tick maturation from
/// level 7 to level 8 (`ready` for bone meal extraction).
pub struct Composter {
    /// Current `level` property (`0..=8`).
    pub level: u8,
    /// Pre-interned states for `level=0..=8`.
    pub levels: [StateId; 9],
}

impl Composter {
    /// `ComposterBlock.addItem`: advance `level` by 1 if guaranteed (`level == 0`
    /// or `chance >= 1.0`) or the RNG succeeds; at `level == 7`, schedule the
    /// 20-tick maturation tick to `level == 8`.
    pub(crate) fn insert_item(ctx: &mut TickCtx<'_>, pos: Pos, level: u8, chance: f32) {
        if level >= 7 {
            return;
        }
        let succeeds = level == 0
            || chance >= 1.0
            || match ctx.item_entities.rng.as_mut() {
                Some(rng) if matches!(ctx.item_entities.data_version, Some(5116..)) => {
                    // MC 26.4+ (`Compostable` data-driven `WeightedList` of weight/100).
                    let weight = (chance * 100.0).round() as i32;
                    rng.next_int(100) < weight
                }
                Some(rng) => rng.next_double() < f64::from(chance),
                None => false,
            };
        if !succeeds {
            return;
        }
        let next_level = level + 1;
        let Some(next_state) = ctx
            .states
            .get(&format!("minecraft:composter[level={next_level}]"))
        else {
            return;
        };
        ctx.set(pos, next_state);
        ctx.poke_container_output(pos);
        ctx.vibrate(pos, crate::sculk::CHANGES);
        if next_level == 7 {
            ctx.schedule(pos, 20, TickPriority::Normal);
        }
    }

    /// `ComposterBlock.empty`: reset a `level=8` composter to `level=0` after
    /// bone meal extraction.
    pub(crate) fn empty(ctx: &mut TickCtx<'_>, pos: Pos) {
        let Some(empty_state) = ctx.states.get("minecraft:composter[level=0]") else {
            return;
        };
        ctx.set(pos, empty_state);
        ctx.poke_container_output(pos);
        ctx.vibrate(pos, crate::sculk::CHANGES);
    }
}

impl BlockBehaviour for Composter {
    /// `ComposterBlock.tick`: 20 ticks after reaching `level=7`, become `level=8`.
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.level == 7 {
            ctx.set(pos, self.levels[8]);
            ctx.poke_container_output(pos);
        }
    }

    fn name(&self) -> &'static str {
        "composter"
    }
}

/// A note block.
///
/// Everything here is read from `NoteBlock`'s bytecode and confirmed by capture
/// (`note_powered.json`, `note_click.json`):
///
/// - `neighborChanged` compares `hasNeighborSignal` with the `powered` property
///   and updates it **synchronously** — no scheduled tick, so the flip lands on
///   the same tick as the change that caused it.
/// - The note *plays* via a block event (`level.blockEvent(pos, this, 0, 0)`),
///   queued only on the rising edge, and only if the instrument can sound —
///   for the ordinary instruments that means **air above**.
/// - A right-click (`useWithoutItem`) cycles the `note` property and then plays.
///   The pitch change is what an adjacent observer sees, which is how a note
///   block acts as the trigger of a manual contraption.
pub struct NoteBlock<P: PowerSource> {
    /// Whether this state is the powered one.
    pub powered: bool,
    /// Unpowered/powered states at this pitch.
    pub states: StatePair,
    /// The state a click turns this one into: same powered flag, next pitch.
    pub cycled: StateId,
    /// This state's `instrument`.
    pub instrument: &'static str,
    /// Numeric instrument index into [`crate::vanilla::NOTE_INSTRUMENTS`].
    pub instrument_id: u8,
    /// The same state under each ground instrument, for O(1) shape-update
    /// recomputation without string lookup.
    pub instrument_states: [Option<StateId>; crate::vanilla::NOTE_INSTRUMENTS.len()],
    /// Dense per-`StateId` instrument table shared across all note blocks.
    pub instrument_table: std::sync::Arc<[u8]>,
    /// How power is read.
    pub power: P,
}

impl<P: PowerSource> NoteBlock<P> {
    /// Vanilla's `Level.hasNeighborSignal`: any of the six neighbours powering us.
    #[inline]
    fn has_neighbor_signal(
        &self,
        world: &World,
        outs: &crate::behaviour::ComparatorOutputs,
        pos: Pos,
    ) -> bool {
        self.power.has_neighbor_signal(world, outs, pos)
    }

    /// Queue the "play a note" block event, if the instrument can sound.
    ///
    /// `playNote` refuses when a block sits on top (for instruments that do not
    /// work above a note block, which is all the ordinary ones). The event has no
    /// observable effect on the world — it is sound — but it is queued for
    /// structural fidelity, and [`NoteBlock::on_block_event`] consumes it.
    fn play(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if ctx.get(pos.offset(Dir::Up)) == StateId::AIR {
            ctx.queue_event(pos, 0, 0);
            ctx.vibrate(pos, crate::sculk::OPENS);
        }
    }
}

impl<P: PowerSource> BlockBehaviour for NoteBlock<P> {
    /// `NoteBlock.updateShape`: a **vertical** shape update recomputes the
    /// instrument, which comes from the block above when that instrument
    /// works above a note block, and otherwise from the block below. Like a
    /// repeater's `locked`, the property is derived, so a community build
    /// carries whatever it was saved with until placement corrects it.
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if !matches!(from, Dir::Up | Dir::Down) {
            return;
        }
        let below_id = ctx.world.get(pos.offset(Dir::Down));
        let wanted_id = if !self.instrument_table.is_empty() {
            self.instrument_table
                .get(below_id.raw() as usize)
                .copied()
                .unwrap_or(0)
        } else {
            let below = ctx.states.descriptor(below_id).unwrap_or("minecraft:air");
            crate::vanilla::note_instrument_id(crate::vanilla::instrument_below(below))
        };
        if wanted_id == self.instrument_id {
            return;
        }
        if let Some(state) = self.instrument_states.get(usize::from(wanted_id)).copied().flatten() {
            // A changed support block updates the instrument. In 1.21+ (3953+),
            // flag-2 updateShape notifies observers watching the note block.
            if matches!(ctx.item_entities.data_version, Some(3953..)) {
                ctx.set_shape_only(pos, state);
            } else {
                ctx.set_quiet(pos, state);
            }
        }
    }

    /// `NoteBlock.neighborChanged`: follow the neighbour signal synchronously,
    /// playing on the rising edge only.
    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        let signal = self.has_neighbor_signal(ctx.world, ctx.comparator_out, pos);
        if signal == self.powered {
            return;
        }
        if signal {
            self.play(ctx, pos);
        }
        ctx.set(pos, self.states.get(signal));
    }

    /// `NoteBlock.useWithoutItem`: cycle the pitch, then play.
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        ctx.set(pos, self.cycled);
        self.play(ctx, pos);
    }

    /// `NoteBlock.triggerEvent`: the note sounds; nothing in the world changes.
    fn on_block_event(&self, _ctx: &mut TickCtx<'_>, _pos: Pos, _id: u8, _param: u8) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "note_block"
    }
}

/// Leaves — `LeavesBlock`, for their *scheduling* only.
///
/// A shape update makes leaves book a tick to re-check their `distance`, and
/// that schedule is observable in the game's pending queue even when nothing
/// comes of it. Every leaf block in this corpus is `persistent=true` with no
/// logs nearby, so the tick recomputes the same distance and writes nothing —
/// which is why the tick itself is a no-op here.
///
/// Decay is not modelled: non-persistent leaves cut off from wood would
/// disappear in vanilla and will not here. No fixture depends on it, and a
/// half-implemented decay would be worse than a named gap.
pub struct Leaves<P: PowerSource> {
    /// This state's `distance`.
    pub distance: u8,
    /// The same leaf at each distance 1..=7, for the rewrite.
    pub family: [Option<StateId>; 8],
    /// How to read a neighbour's distance.
    pub rules: P,
}

impl<P: PowerSource> crate::behaviour::BlockBehaviour for Leaves<P> {
    /// `LeavesBlock.updateShape`: book a re-check unless the changed neighbour
    /// already accounts for this leaf's distance.
    ///
    /// The condition is the game's, verbatim — `distance != 1 || DISTANCE !=
    /// distance` where `distance` is the *changed neighbour's* distance plus
    /// one. It declines to schedule in exactly one case: a leaf already at
    /// distance 1 hearing from a log. There is deliberately no queue guard;
    /// `LevelChunkTicks` deduplicates pending bookings on its own, and adding
    /// `willTickThisTick` on top of that drops the booking a leaf makes while
    /// its own tick is running — which is precisely when a piston has just set
    /// a log down beside it.
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        let distance = self
            .rules
            .leaf_distance(ctx.world, pos.offset(from))
            .saturating_add(1);
        if distance != 1 || self.distance != distance {
            ctx.schedule(pos, 1, TickPriority::Normal);
        }
    }

    /// `LeavesBlock.tick` → `updateDistance`: one more than the nearest
    /// neighbour's, capped at 7, written **loudly** (flag 3).
    ///
    /// It matters more than foliage bookkeeping suggests. A door that carries
    /// logs past a leaf block changes that leaf's `distance`, and the write
    /// notifies its neighbours like any other — which is what drives the
    /// observers watching it. Leaving the tick a no-op cost the 4x4 vault two
    /// whole steps of its opening sequence.
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let mut nearest = 7u8;
        for dir in crate::pos::JAVA_DIRECTIONS {
            nearest = nearest.min(
                self.rules
                    .leaf_distance(ctx.world, pos.offset(dir))
                    .saturating_add(1),
            );
            if nearest == 1 {
                break;
            }
        }
        if nearest != self.distance {
            if let Some(state) = self.family.get(nearest as usize).copied().flatten() {
                ctx.set(pos, state);
            }
        }
    }

    fn name(&self) -> &'static str {
        "leaves"
    }
}

/// A lever — `LeverBlock`.
///
/// `useWithoutItem` cycles `powered` (loud write), then additionally updates
/// the neighbours of the block it is attached to: a powered lever powers
/// every face weakly and its support block **strongly**, so components on the
/// far side of that block hear the flip through the extra update wave.
pub struct Lever<P: PowerSource> {
    /// Current `powered`.
    pub powered: bool,
    /// The unpowered/powered pair.
    pub states: StatePair,
    /// The direction from the lever to its support block (floor → down,
    /// ceiling → up, wall → behind the facing).
    pub attached: crate::pos::Dir,
    /// The world's power rules, for what can hold a lever.
    pub power: P,
}

impl<P: PowerSource> crate::behaviour::BlockBehaviour for Lever<P> {
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        // pull: setBlock (entry 1, via set), then updateNeighbours —
        // updateNeighborsAt(pos) again and at the support block.
        ctx.set(
            pos,
            if self.powered {
                self.states.off
            } else {
                self.states.on
            },
        );
        ctx.update_neighbors_at(pos);
        ctx.update_neighbors_at(pos.offset(self.attached));
        ctx.vibrate(pos, opens(!self.powered));
    }

    /// `FaceAttachedHorizontalDirectionalBlock.updateShape`: a lever falls off
    /// what no longer holds it.
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if from == self.attached
            && !self.power.holds_attachment(ctx, pos.offset(from), from.opposite())
        {
            ctx.drop_unsupported(pos);
        }
    }

    /// `LeverBlock.affectNeighborsAfterRemoval`: a lever broken while on.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.powered {
            ctx.update_neighbors_at(pos);
            ctx.update_neighbors_at(pos.offset(self.attached));
        }
    }

    fn name(&self) -> &'static str {
        "lever"
    }
}

/// A lightning rod (`minecraft:lightning_rod` and oxidized/waxed copper
/// variants — `LightningRodBlock`).
///
/// While `powered=true` it emits weak power 15 in all six directions and strong
/// power 15 into its mounted support block (`pos.offset(facing.opposite())`).
/// On placement while powered with no pending tick it schedules an 8-tick
/// turn-off (`ACTIVATION_TICKS = 8`); on its scheduled tick it clears `powered`
/// and notifies the support block's neighbours; on removal while powered it
/// likewise notifies the support block's neighbours. Waterlogged rods spread
/// source water on shape/fluid ticks.
pub struct LightningRod<R: crate::fluid::FluidWorld> {
    /// Current `powered`.
    pub powered: bool,
    /// Direction the rod points (`FACING`); its mounted support block is at
    /// `pos.offset(facing.opposite())`.
    pub facing: Dir,
    /// Current `waterlogged`.
    pub waterlogged: bool,
    /// The unpowered/powered state pair (preserving `facing` and `waterlogged`).
    pub states: StatePair,
    /// Fluid rules for waterlogged source spread.
    pub rules: R,
}

impl<R: crate::fluid::FluidWorld + 'static> BlockBehaviour for LightningRod<R> {
    /// `LightningRodBlock.onPlace`: a powered rod placed (or landed from a
    /// piston move) with no pending tick books its 8-tick turn-off.
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.powered && !ctx.ticks.is_pending(pos) {
            ctx.schedule(pos, 8, TickPriority::Normal);
        }
    }

    /// `LightningRodBlock.tick`: clear `powered` (loud write) and notify the
    /// mounted support block's neighbours (`updateNeighbours`).
    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.powered {
            ctx.set(pos, self.states.off);
            ctx.update_neighbors_at(pos.offset(self.facing.opposite()));
        }
    }

    /// `LightningRodBlock.affectNeighborsAfterRemoval`: notify the mounted
    /// support block's neighbours when a powered rod leaves.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.powered {
            ctx.update_neighbors_at(pos.offset(self.facing.opposite()));
        }
    }

    /// `LightningRodBlock.updateShape`: schedule water spread when waterlogged.
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        if self.waterlogged {
            crate::fluid::schedule_fluid(ctx, pos);
        }
    }

    fn on_fluid_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.waterlogged {
            crate::fluid::spread(&self.rules, ctx, pos, crate::fluid::WaterKind::Source);
        }
    }

    fn redstone_power(&self, _world: &World, _pos: Pos, _dir: Dir) -> u8 {
        if self.powered { 15 } else { 0 }
    }

    fn name(&self) -> &'static str {
        "lightning_rod"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pos::Bounds;
    use crate::schedule::{EventQueue, TickQueue};
    use crate::state::StateRegistry;

    /// A power model where designated states emit in all directions.
    #[derive(Clone)]
    struct Sources {
        powered: Vec<StateId>,
        diodes: Vec<(StateId, Dir)>,
    }

    impl PowerSource for Sources {
        fn is_powered(
            &self,
            world: &World,
            _outs: &crate::behaviour::ComparatorOutputs,
            pos: Pos,
            _toward: Dir,
        ) -> bool {
            self.powered.contains(&world.get(pos))
        }
        fn is_diode(&self, world: &World, pos: Pos) -> bool {
            let state = world.get(pos);
            self.diodes.iter().any(|(s, _)| *s == state)
        }
        fn diode_facing(&self, world: &World, pos: Pos) -> Option<Dir> {
            let state = world.get(pos);
            self.diodes
                .iter()
                .find(|(s, _)| *s == state)
                .map(|(_, d)| *d)
        }
    }

    fn ctx_parts() -> (World, TickQueue, EventQueue, StateRegistry) {
        (
            World::new(Bounds::new(Pos::new(-4, 0, -4), Pos::new(8, 4, 4))),
            TickQueue::new(),
            EventQueue::new(),
            StateRegistry::new(),
        )
    }

    #[test]
    fn repeater_delay_is_the_property_times_two() {
        // Verified from RepeaterBlock.getDelay: the property is in redstone ticks,
        // the scheduler in game ticks.
        for (property, expected) in [(1u8, 2u64), (2, 4), (3, 6), (4, 8)] {
            let repeater = Repeater {
                facing: Dir::East,
                delay: property,
                powered: false,
                states: StatePair {
                    off: StateId(1),
                    on: StateId(2),
                },
                cycled: None,
                locked: false,
                locked_twin: None,
                power: Sources {
                    powered: vec![],
                    diodes: vec![],
                },
            };
            assert_eq!(repeater.delay_ticks(), expected, "delay={property}");
        }
    }

    #[test]
    fn a_repeater_schedules_at_high_when_turning_on() {
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        world.set(Pos::new(1, 1, 0), source);

        let repeater = Repeater {
            facing: Dir::East,
            delay: 1,
            powered: false,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            cycled: None,
            locked: false,
            locked_twin: None,
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };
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
        repeater.on_neighbor_changed(&mut ctx, Pos::new(0, 1, 0), Dir::East);

        let due = ticks.drain_due(2);
        assert_eq!(due.len(), 1, "must schedule");
        assert_eq!(due[0].priority, TickPriority::High, "turning on is HIGH");
        assert_eq!(due[0].target, 2, "delay 1 == 2 game ticks");
    }

    #[test]
    fn a_powered_repeater_turning_off_schedules_at_very_high() {
        // Verified ordering: turning off outranks turning on.
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let repeater = Repeater {
            facing: Dir::East,
            delay: 1,
            powered: true,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            cycled: None,
            locked: false,
            locked_twin: None,
            power: Sources {
                powered: vec![],
                diodes: vec![],
            },
        };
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
        repeater.on_neighbor_changed(&mut ctx, Pos::new(0, 1, 0), Dir::East);

        let due = ticks.drain_due(2);
        assert_eq!(due[0].priority, TickPriority::VeryHigh);
    }

    #[test]
    fn a_side_locking_repeater_jumps_the_queue() {
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        let downstream = StateId(5);
        world.set(Pos::new(1, 1, 0), source);
        world.set(Pos::new(-1, 1, 0), downstream);

        let repeater = Repeater {
            facing: Dir::East,
            delay: 1,
            powered: false,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            cycled: None,
            locked: false,
            locked_twin: None,
            power: Sources {
                powered: vec![source],
                diodes: vec![(downstream, Dir::North)],
            },
        };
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
        repeater.on_neighbor_changed(&mut ctx, Pos::new(0, 1, 0), Dir::East);

        let due = ticks.drain_due(2);
        assert_eq!(due[0].priority, TickPriority::ExtremelyHigh);
    }

    #[test]
    fn a_diode_never_double_schedules() {
        // The game checks for a pending tick first. Without it every delay doubles.
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        world.set(Pos::new(1, 1, 0), source);

        let repeater = Repeater {
            facing: Dir::East,
            delay: 2,
            powered: false,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            cycled: None,
            locked: false,
            locked_twin: None,
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };
        let pos = Pos::new(0, 1, 0);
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
        repeater.on_neighbor_changed(&mut ctx, pos, Dir::East);
        repeater.on_neighbor_changed(&mut ctx, pos, Dir::East);
        repeater.on_neighbor_changed(&mut ctx, pos, Dir::East);

        assert_eq!(ticks.len(), 1, "three notifications, one scheduled tick");
    }

    #[test]
    fn a_torch_schedules_at_normal_so_it_runs_after_every_diode() {
        // RedstoneTorchBlock uses the scheduleTick overload without a priority, so
        // torches sit at NORMAL while diodes sit at HIGH or above. That ordering
        // decides which component observes which.
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        let support = Pos::new(0, 0, 0);
        world.set(support, source);

        let torch = Torch {
            attached: Dir::Down,
            lit: true,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };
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
        torch.on_neighbor_changed(&mut ctx, Pos::new(0, 1, 0), Dir::Down);

        let due = ticks.drain_due(TORCH_DELAY);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].priority, TickPriority::Normal);
        assert_eq!(due[0].target, TORCH_DELAY);
    }

    #[test]
    fn a_torch_inverts_its_support() {
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        let lit = StateId(2);
        let unlit = StateId(1);
        let torch_pos = Pos::new(0, 1, 0);
        world.set(Pos::new(0, 0, 0), source);
        world.set(torch_pos, lit);

        let torch = Torch {
            attached: Dir::Down,
            lit: true,
            states: StatePair {
                off: unlit,
                on: lit,
            },
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };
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
        torch.on_scheduled_tick(&mut ctx, torch_pos);

        assert_eq!(
            world.get(torch_pos),
            unlit,
            "powered support unlights the torch"
        );
    }

    #[test]
    fn a_lit_torch_powers_every_side_but_its_support() {
        let torch = Torch {
            attached: Dir::Down,
            lit: true,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            power: Sources {
                powered: vec![],
                diodes: vec![],
            },
        };
        let world = World::new(Bounds::new(Pos::new(0, 0, 0), Pos::new(1, 1, 1)));
        assert_eq!(torch.redstone_power(&world, Pos::new(0, 1, 0), Dir::Up), 15);
        assert_eq!(
            torch.redstone_power(&world, Pos::new(0, 1, 0), Dir::North),
            15
        );
        assert_eq!(
            torch.redstone_power(&world, Pos::new(0, 1, 0), Dir::Down),
            0,
            "never back into its own support"
        );
    }

    #[test]
    fn comparator_delay_is_fixed_at_two() {
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        world.set(Pos::new(1, 1, 0), source);

        let comparator = Comparator {
            facing: Dir::East,
            powered: false,
            mode: ComparatorMode::Subtract,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            toggled: None,
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };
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
        comparator.on_neighbor_changed(&mut ctx, Pos::new(0, 1, 0), Dir::East);

        let due = ticks.drain_due(COMPARATOR_DELAY);
        assert_eq!(due.len(), 1);
        assert_eq!(
            due[0].target, COMPARATOR_DELAY,
            "always 2, unlike a repeater"
        );
    }

    #[test]
    fn a_repeater_locked_from_the_side_schedules_nothing() {
        // DiodeBlock.isLocked returns early, before the input is even considered.
        // A locked repeater that still scheduled would flicker its output whenever
        // its input moved, which is precisely what locking exists to prevent.
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        let side_diode = StateId(5);
        let pos = Pos::new(0, 1, 0);

        world.set(pos.offset(Dir::East), source); // live input
        world.set(pos.offset(Dir::North), side_diode); // locking diode on the side

        let repeater = Repeater {
            facing: Dir::East,
            delay: 1,
            powered: false,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            cycled: None,
            locked: false,
            locked_twin: None,
            power: Sources {
                powered: vec![source, side_diode],
                diodes: vec![(side_diode, Dir::South)],
            },
        };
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
        repeater.on_neighbor_changed(&mut ctx, pos, Dir::East);

        assert!(ticks.is_empty(), "a locked repeater must schedule nothing");
    }

    #[test]
    fn only_a_powered_side_diode_locks() {
        // An unpowered diode beside a repeater does not lock it.
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        let side_diode = StateId(5);
        let pos = Pos::new(0, 1, 0);
        world.set(pos.offset(Dir::East), source);
        world.set(pos.offset(Dir::North), side_diode);

        let repeater = Repeater {
            facing: Dir::East,
            delay: 1,
            powered: false,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            cycled: None,
            locked: false,
            locked_twin: None,
            power: Sources {
                powered: vec![source], // side diode present but NOT powered
                diodes: vec![(side_diode, Dir::South)],
            },
        };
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
        repeater.on_neighbor_changed(&mut ctx, pos, Dir::East);

        assert_eq!(ticks.len(), 1, "an unpowered side diode must not lock");
    }

    #[test]
    fn a_diode_above_or_below_cannot_lock() {
        // Locking is checked only on the two horizontal perpendicular sides.
        assert_eq!(perpendicular(Dir::East), [Dir::North, Dir::South]);
        assert_eq!(perpendicular(Dir::North), [Dir::East, Dir::West]);
    }

    #[test]
    fn subtract_mode_passes_the_rear_signal_when_no_side_input() {
        // Trace-confirmed: a subtract comparator fed 15 from behind with nothing at
        // its sides output 15, lighting the dust beyond it at 15 then 14.
        assert_eq!(ComparatorMode::Subtract.output(15, 0), 15);
        assert_eq!(ComparatorMode::Subtract.output(9, 0), 9);
    }

    #[test]
    fn subtract_mode_reduces_by_the_side_signal() {
        // Captured: rear 15 against a side dust at 14 lit the output dust at 1.
        assert_eq!(ComparatorMode::Subtract.output(15, 14), 1);
        assert_eq!(ComparatorMode::Subtract.output(15, 4), 11);
        assert_eq!(ComparatorMode::Subtract.output(3, 9), 0, "never below zero");
    }

    #[test]
    fn compare_mode_is_all_or_nothing() {
        // Both captured: rear 15 / side 14 passed 15 through, while rear 13 against
        // a side of 14 left the comparator unpowered and its output dust at 0.
        assert_eq!(
            ComparatorMode::Compare.output(15, 14),
            15,
            "side loses, pass through"
        );
        assert_eq!(
            ComparatorMode::Compare.output(13, 14),
            0,
            "side wins, output nothing"
        );
        assert_eq!(
            ComparatorMode::Compare.output(15, 15),
            15,
            "a tie still passes"
        );
    }

    #[test]
    fn a_comparator_emits_only_from_its_output_side() {
        let (mut world, _t, _e, _s) = ctx_parts();
        let source = StateId(9);
        let pos = Pos::new(0, 1, 0);
        world.set(pos.offset(Dir::East), source);

        let comparator = Comparator {
            facing: Dir::East,
            powered: true,
            mode: ComparatorMode::Subtract,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            toggled: None,
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };
        // Input arrives on the facing side, so output leaves the opposite side.
        assert_eq!(comparator.redstone_power(&world, pos, Dir::West), 15);
        assert_eq!(comparator.redstone_power(&world, pos, Dir::East), 0);
        assert_eq!(comparator.redstone_power(&world, pos, Dir::North), 0);
    }

    #[test]
    fn a_torch_burns_out_when_driven_too_hard() {
        // Without this a torch clock runs forever in simulation and stalls in the
        // game — a divergence that invalidates any timing result built on it.
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        let lit = StateId(2);
        let unlit = StateId(1);
        let pos = Pos::new(0, 1, 0);
        let support = Pos::new(0, 0, 0);
        world.set(support, source);
        world.set(pos, lit);

        let mut toggles = Vec::new();
        let torch = Torch {
            attached: Dir::Down,
            lit: true,
            states: StatePair {
                off: unlit,
                on: lit,
            },
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };

        // One turn-off short of the limit, all inside the window.
        for t in 0..MAX_RECENT_TOGGLES - 1 {
            toggles.push((pos, t as u64));
        }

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
            toggles: &mut toggles,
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
        torch.on_scheduled_tick(&mut ctx, pos);

        assert_eq!(world.get(pos), unlit, "the last turn-off still happens");
        assert_eq!(toggles.len(), MAX_RECENT_TOGGLES);
        assert_eq!(
            ticks.pending(),
            [(10 + TORCH_RESTART_DELAY, pos)],
            "burnt out: nothing before the restart check"
        );
    }

    #[test]
    fn a_torch_toggles_normally_below_the_burnout_threshold() {
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        let lit = StateId(2);
        let unlit = StateId(1);
        let pos = Pos::new(0, 1, 0);
        world.set(Pos::new(0, 0, 0), source);
        world.set(pos, lit);

        let mut toggles: Vec<(Pos, u64)> = (0..MAX_RECENT_TOGGLES - 1)
            .map(|t| (pos, t as u64))
            .collect();
        let torch = Torch {
            attached: Dir::Down,
            lit: true,
            states: StatePair {
                off: unlit,
                on: lit,
            },
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };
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
            toggles: &mut toggles,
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
        torch.on_scheduled_tick(&mut ctx, pos);

        assert_eq!(world.get(pos), unlit, "one below the limit still toggles");
    }

    #[test]
    fn toggles_outside_the_window_do_not_count_toward_burnout() {
        // RECENT_TOGGLE_TIMER is 60 ticks, read as the literal 60L in the class.
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let source = StateId(9);
        let lit = StateId(2);
        let unlit = StateId(1);
        let pos = Pos::new(0, 1, 0);
        world.set(Pos::new(0, 0, 0), source);
        world.set(pos, lit);

        // Plenty of toggles, but all long expired.
        let mut toggles: Vec<(Pos, u64)> = (0..MAX_RECENT_TOGGLES * 2)
            .map(|t| (pos, t as u64))
            .collect();
        let torch = Torch {
            attached: Dir::Down,
            lit: true,
            states: StatePair {
                off: unlit,
                on: lit,
            },
            power: Sources {
                powered: vec![source],
                diodes: vec![],
            },
        };
        let mut ctx = TickCtx {
            drain: None,
            behaviours: None,
            world: &mut world,
            ticks: &mut ticks,
            fluids: &mut TickQueue::new(),
            events: &mut events,
            states: &states,
            tick: 500,
            boundary: false,
            updates: &mut Vec::new(),
            moves: &mut Vec::new(),
            toggles: &mut toggles,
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
        torch.on_scheduled_tick(&mut ctx, pos);

        assert_eq!(
            world.get(pos),
            unlit,
            "expired toggles must not burn it out"
        );
    }

    /// A power model with per-position strengths, needed to exercise priming.
    #[derive(Clone)]
    struct Levels {
        levels: Vec<(Pos, u8)>,
        diodes: Vec<(StateId, Dir)>,
    }

    impl PowerSource for Levels {
        fn is_powered(
            &self,
            world: &World,
            outs: &crate::behaviour::ComparatorOutputs,
            pos: Pos,
            toward: Dir,
        ) -> bool {
            self.signal_strength(world, outs, pos, toward) > 0
        }
        fn is_diode(&self, world: &World, pos: Pos) -> bool {
            let s = world.get(pos);
            self.diodes.iter().any(|(d, _)| *d == s)
        }
        fn diode_facing(&self, world: &World, pos: Pos) -> Option<Dir> {
            let s = world.get(pos);
            self.diodes.iter().find(|(d, _)| *d == s).map(|(_, f)| *f)
        }
        fn signal_strength(
            &self,
            _world: &World,
            _outs: &crate::behaviour::ComparatorOutputs,
            pos: Pos,
            _toward: Dir,
        ) -> u8 {
            self.levels
                .iter()
                .find(|(p, _)| *p == pos)
                .map(|(_, l)| *l)
                .unwrap_or(0)
        }
    }

    fn primed_comparator(levels: Levels, powered: bool) -> Comparator<Levels> {
        Comparator {
            facing: Dir::East,
            powered,
            mode: ComparatorMode::Subtract,
            states: StatePair {
                off: StateId(1),
                on: StateId(2),
            },
            toggled: None,
            power: levels,
        }
    }

    #[test]
    fn a_comparator_schedules_on_a_strength_change_alone() {
        // Priming. The comparator stays on either way — only the *strength* moves,
        // from a stored 15 to a computed 9. A repeater in the same situation would
        // do nothing, because its powered flag is unchanged.
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let pos = Pos::new(0, 1, 0);
        let comparator = primed_comparator(
            Levels {
                levels: vec![(pos.offset(Dir::East), 9)],
                diodes: vec![],
            },
            true,
        );

        let mut stored = crate::behaviour::ComparatorOutputs::default();
        stored.insert(pos, 15u8);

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
            comparator_out: &mut stored,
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
        comparator.on_neighbor_changed(&mut ctx, pos, Dir::East);

        assert_eq!(ticks.len(), 1, "a strength-only change must still schedule");
    }

    #[test]
    fn a_comparator_whose_output_is_unchanged_schedules_nothing() {
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let pos = Pos::new(0, 1, 0);
        let comparator = primed_comparator(
            Levels {
                levels: vec![(pos.offset(Dir::East), 15)],
                diodes: vec![],
            },
            true,
        );
        let mut stored = crate::behaviour::ComparatorOutputs::default();
        stored.insert(pos, 15u8);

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
            comparator_out: &mut stored,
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
        comparator.on_neighbor_changed(&mut ctx, pos, Dir::East);

        assert!(ticks.is_empty(), "nothing changed, nothing scheduled");
    }

    #[test]
    fn an_upstream_diode_alone_does_not_prioritize_a_comparator() {
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let pos = Pos::new(0, 1, 0);
        let upstream = StateId(5);
        world.set(pos.offset(Dir::East), upstream);
        let comparator = primed_comparator(
            Levels {
                levels: vec![(pos.offset(Dir::East), 9)],
                diodes: vec![(upstream, Dir::East)],
            },
            false,
        );
        let mut stored = crate::behaviour::ComparatorOutputs::default();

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
            comparator_out: &mut stored,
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
        comparator.on_neighbor_changed(&mut ctx, pos, Dir::East);

        let due = ticks.drain_due(COMPARATOR_DELAY);
        assert_eq!(due[0].priority, TickPriority::Normal);
        assert!(
            TickPriority::VeryHigh < TickPriority::Normal,
            "a repeater turning off outranks it"
        );
    }

    #[test]
    fn a_comparator_feeding_a_diode_schedules_at_high() {
        let (mut world, mut ticks, mut events, states) = ctx_parts();
        let pos = Pos::new(0, 1, 0);
        let downstream = StateId(5);
        world.set(pos.offset(Dir::West), downstream);

        let comparator = primed_comparator(
            Levels {
                levels: vec![(pos.offset(Dir::East), 9)],
                diodes: vec![(downstream, Dir::East)],
            },
            false,
        );
        let mut stored = crate::behaviour::ComparatorOutputs::default();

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
            comparator_out: &mut stored,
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
        comparator.on_neighbor_changed(&mut ctx, pos, Dir::East);

        let due = ticks.drain_due(COMPARATOR_DELAY);
        assert_eq!(
            due[0].priority,
            TickPriority::High,
            "a comparator driving another diode gets priority"
        );
    }

    #[test]
    fn diode_priorities_order_correctly_against_each_other() {
        // The ordering that actually matters when several fire in one tick.
        assert!(TickPriority::ExtremelyHigh < TickPriority::VeryHigh);
        assert!(TickPriority::VeryHigh < TickPriority::High);
        assert!(TickPriority::High < TickPriority::Normal);
    }
}
