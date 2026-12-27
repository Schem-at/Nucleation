//! Redstone dust — `RedStoneWireBlock` + `DefaultRedstoneWireEvaluator`,
//! transcribed.
//!
//! Vanilla relaxes dust **one wire at a time**: a notified wire recomputes its
//! own target strength from the world as it stands, writes it silently
//! (flag 2), and then runs `updateNeighborsAt` for itself and its six
//! neighbours — seven entries whose order is the iteration order of a
//! `HashSet<BlockPos>`, which this module reproduces bucket-for-bucket
//! (`java_hash_order`). The recursion through the collector is what produces
//! the ordered transients ("locational dust") that real builds latch onto —
//! the five community door fixtures refused the previous ideal fixed-point
//! model and forced this transcription.
//!
//! - Target: `blockSignal`, or if that is under 15, `max(blockSignal,
//!   incomingWireSignal)`; incoming scans the four horizontals plus the
//!   diagonal rules (up over a conductor when uncovered, down past a
//!   non-conductor — the glass diode), minus the 1-per-block falloff.
//! - Connection shapes *are* recomputed, from `updateShape` — a wire re-faces
//!   itself whenever a neighbour changes shape, which is how dust follows a
//!   door that moves the blocks around it.

use crate::behaviour::{BlockBehaviour, TickCtx};
use crate::pos::{Dir, Pos};
use crate::state::StateId;
use crate::world::World;

/// What the wire needs to know about everything that is not wire.
pub trait WireWorld: Send + Sync {
    /// Optional local plan for ordinary vanilla dust. Custom rules default
    /// to the original direct calculation.
    #[cfg(feature = "live-wire-plans")]
    fn live_target(&self, _world: &mut World, _outputs: &crate::behaviour::ComparatorOutputs, _pos: Pos) -> Option<u8> {
        None
    }

    /// Where this world's `(0, 0, 0)` sits in the game's coordinates.
    ///
    /// Only `updatePowerStrength`'s `HashSet<BlockPos>` needs it, and only
    /// because that set's iteration order is a function of absolute position.
    /// Zero for a fixture placed at the origin; the recorded origin for a build
    /// captured where it stands.
    fn hash_origin(&self) -> Pos {
        Pos::new(0, 0, 0)
    }

    /// The strongest non-wire signal into the wire at `pos` (vanilla's
    /// `getBlockSignal` with `shouldSignal` off, so wires never count).
    fn block_signal(&self, ctx: &TickCtx<'_>, pos: Pos) -> u8;
    /// Whether the block at `pos` conducts (`isRedstoneConductor`).
    fn conductor(&self, world: &World, pos: Pos) -> bool;
    /// The power level of the wire at `pos`, if it is wire.
    fn wire_power(&self, world: &World, pos: Pos) -> Option<u8>;
    /// The same wire state with a different power level.
    fn wire_with_power(&self, world: &World, pos: Pos, power: u8) -> Option<StateId>;
    /// The wire at `pos` as `(power, [north, south, west, east])`, if it is wire.
    fn wire_shape(&self, world: &World, pos: Pos) -> Option<(u8, [WireSide; 4])>;
    /// The wire state with exactly this power and these connections.
    fn wire_with_shape(&self, power: u8, sides: [WireSide; 4]) -> Option<StateId>;
    /// `shouldConnectTo`: whether dust turns to face the block at `pos`.
    /// `from` is the direction from the wire toward it; `None` asks the
    /// direction-agnostic question the diagonal checks use.
    fn should_connect_to(&self, world: &World, pos: Pos, from: Option<Dir>) -> bool;
    /// Whether dust can climb this neighbour, including the trapdoor case.
    fn sturdy_up(&self, world: &World, pos: Pos) -> bool;
    /// Whether dust can lie on the block at `pos` (`canSurviveOn`). Rule sets
    /// that do not know never pop any.
    fn wire_floor(&self, _ctx: &TickCtx<'_>, _pos: Pos) -> bool {
        true
    }
    /// Whether the block fills the cell with its collision shape.
    fn full_block(&self, world: &World, pos: Pos) -> bool;
    /// Whether the horizontal face back toward the wire supports an `up`
    /// connection. Rule sets without per-face data retain their cube check.
    fn wire_side_sturdy(&self, world: &World, pos: Pos, _face: Dir) -> bool {
        self.full_block(world, pos)
    }

    /// Whether the shape updates of the wire at `pos` would turn other dust. Dust
    /// that already lies as it should ignores them, so only dust saved with the
    /// wrong arms turns. Rule sets that do not know say no.
    fn turns_dust(&self, _world: &World, _pos: Pos) -> bool {
        false
    }

    /// `getIncomingWireSignal`: the strongest neighbouring wire, minus one.
    ///
    /// Concrete rule tables may override this to fuse world reads without
    /// changing the result.
    fn incoming_signal(&self, world: &World, pos: Pos) -> u8
    where
        Self: Sized,
    {
        incoming(self, world, pos)
    }
}

/// A dust connection: `RedstoneSide`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WireSide {
    /// `none` — no connection on this face.
    None,
    /// `side` — connected horizontally.
    Side,
    /// `up` — connected, and climbing the block on this face.
    Up,
}

impl WireSide {
    /// `RedstoneSide.isConnected`: `up` and `side` both carry signal.
    pub fn connected(self) -> bool {
        self != WireSide::None
    }
}

/// The four horizontals in the order the connection arrays use.
pub const WIRE_SIDES: [Dir; 4] = [Dir::North, Dir::South, Dir::West, Dir::East];

/// The index into a connection array for a horizontal direction.
#[inline]
pub(crate) fn side_index(dir: Dir) -> Option<usize> {
    match dir {
        Dir::North => Some(0),
        Dir::South => Some(1),
        Dir::West => Some(2),
        Dir::East => Some(3),
        Dir::Down | Dir::Up => None,
    }
}

/// `RedStoneWireBlock.getConnectingSide`: what the wire at `pos` does on the
/// face toward `dir`.
///
/// `can_connect_up` is the caller's cached "nothing solid overhead", because a
/// covered wire cannot climb anything.
pub fn connecting_side(
    rules: &dyn WireWorld,
    world: &World,
    pos: Pos,
    dir: Dir,
    can_connect_up: bool,
) -> WireSide {
    let side = pos.offset(dir);
    let climbs = can_connect_up
        && rules.sturdy_up(world, side)
        && rules.should_connect_to(world, side.offset(Dir::Up), None);
    if climbs {
        let out = if rules.wire_side_sturdy(world, side, dir.opposite()) {
            WireSide::Up
        } else {
            WireSide::Side
        };
        if crate::diagnostics::trace_side_enabled() {
            trace_side(rules, world, pos, dir, out, can_connect_up, true);
        }
        return out;
    }
    // Otherwise the wire faces the block only if that block takes a signal, or
    // if there is dust below it to step down onto — and a conductor blocks the
    // step down, which is what makes glass a diode.
    let out = if !rules.should_connect_to(world, side, Some(dir))
        && (rules.conductor(world, side)
            || !rules.should_connect_to(world, side.offset(Dir::Down), None))
    {
        WireSide::None
    } else {
        WireSide::Side
    };
    if crate::diagnostics::trace_side_enabled() {
        trace_side(rules, world, pos, dir, out, can_connect_up, false);
    }
    out
}

/// `MC_TICK_TRACE_SIDE=x,y,z[;...]` — why a wire faced the way it did.
///
/// Connection shape is decided by a five-term expression over the neighbour,
/// the block above it and the block below it, and a wrong answer looks
/// identical to a missing update from the outside. Printing the terms is the
/// difference between reading the divergence and guessing at it.
fn trace_side(
    rules: &dyn WireWorld,
    world: &World,
    pos: Pos,
    dir: Dir,
    out: WireSide,
    can_connect_up: bool,
    climbed: bool,
) {
    let Some(filter) = crate::diagnostics::var_os("MC_TICK_TRACE_SIDE") else {
        return;
    };
    let wanted = filter.to_string_lossy().split(';').any(|t| {
        let c: Vec<i32> = t.split(',').filter_map(|v| v.trim().parse().ok()).collect();
        c.len() == 3 && c[0] == pos.x && c[1] == pos.y && c[2] == pos.z
    });
    if !wanted {
        return;
    }
    let side = pos.offset(dir);
    eprintln!(
        "[side] {:?} {dir:?} -> {out:?} via {}  canUp={can_connect_up} sturdyUp={} aboveConnects={} \
sturdyFace={} sideConnects={} cond={} belowConnects={}",
        (pos.x, pos.y, pos.z),
        if climbed { "climb" } else { "flat" },
        rules.sturdy_up(world, side),
        rules.should_connect_to(world, side.offset(Dir::Up), None),
        rules.wire_side_sturdy(world, side, dir.opposite()),
        rules.should_connect_to(world, side, Some(dir)),
        rules.conductor(world, side),
        rules.should_connect_to(world, side.offset(Dir::Down), None),
    );
}

/// `getConnectionState`: recompute every unconnected face, then apply the
/// symmetry rule — a wire connected on one axis only spreads *across* the
/// other, so a single-neighbour cell renders as a line rather than a stub.
///
/// A wire that was a dot and stays a dot keeps its dot shape; that is the one
/// case vanilla leaves alone.
pub fn connection_state(
    rules: &dyn WireWorld,
    world: &World,
    pos: Pos,
    current: [WireSide; 4],
) -> [WireSide; 4] {
    let can_connect_up = !rules.conductor(world, pos.offset(Dir::Up));
    spread(
        current,
        WIRE_SIDES.map(|dir| connecting_side(rules, world, pos, dir, can_connect_up)),
    )
}

#[inline]
fn connecting_side_vanilla(
    rules: &crate::vanilla::VanillaRules,
    world: &World,
    pos: Pos,
    dir: Dir,
    can_connect_up: bool,
) -> WireSide {
    use crate::vanilla::{INFO_CONDUCTOR, INFO_STURDY_UP, INFO_WIRE};
    let side = pos.offset(dir);
    let side_state = world.get(side);
    let side_info = rules.info(side_state);
    let climbs = can_connect_up
        && (side_info & INFO_STURDY_UP != 0)
        && (rules.info(world.get(side.offset(Dir::Up))) & INFO_WIRE != 0);
    if climbs {
        let out = if rules.sturdy_face(side_state, dir.opposite()) {
            WireSide::Up
        } else {
            WireSide::Side
        };
        if crate::diagnostics::trace_side_enabled() {
            trace_side(rules, world, pos, dir, out, can_connect_up, true);
        }
        return out;
    }
    let out = if !rules.wire_connects(side_state, dir)
        && ((side_info & INFO_CONDUCTOR != 0)
            || (rules.info(world.get(side.offset(Dir::Down))) & INFO_WIRE == 0))
    {
        WireSide::None
    } else {
        WireSide::Side
    };
    if crate::diagnostics::trace_side_enabled() {
        trace_side(rules, world, pos, dir, out, can_connect_up, false);
    }
    out
}

/// The arms of a wire whose faces connect as `sides` say, having had `current`:
/// connected on one axis only, it spreads across the other.
#[inline]
fn spread(current: [WireSide; 4], mut sides: [WireSide; 4]) -> [WireSide; 4] {
    let was_dot = current.iter().all(|s| !s.connected());
    if was_dot && sides.iter().all(|s| !s.connected()) {
        return sides;
    }
    let [north, south, west, east] = sides;
    let no_north_south = !north.connected() && !south.connected();
    let no_west_east = !west.connected() && !east.connected();
    if !west.connected() && no_north_south {
        sides[2] = WireSide::Side;
    }
    if !east.connected() && no_north_south {
        sides[3] = WireSide::Side;
    }
    if !north.connected() && no_west_east {
        sides[0] = WireSide::Side;
    }
    if !south.connected() && no_west_east {
        sides[1] = WireSide::Side;
    }
    sides
}

/// `RedStoneWireBlock.updateShape`, called from the side or from above. `facing`
/// says what a face of the wire connects to now.
#[inline]
fn updated_shape(
    current: [WireSide; 4],
    from: Dir,
    facing: impl Fn(Dir) -> WireSide,
) -> [WireSide; 4] {
    if let Some(index) = side_index(from) {
        let is_cross = current.iter().all(|s| s.connected());
        let side = facing(from);
        if side.connected() == current[index].connected() && !is_cross {
            let mut sides = current;
            sides[index] = side;
            return sides;
        }
    }
    spread(current, WIRE_SIDES.map(facing))
}

/// [`WireWorld::turns_dust`] for vanilla dust: asks each wire that
/// `updateNeighbourShapes` and `updateIndirectNeighbourShapes` would reach.
pub(crate) fn turns_dust_vanilla(
    rules: &crate::vanilla::VanillaRules,
    world: &World,
    pos: Pos,
) -> bool {
    use crate::vanilla::{INFO_CONDUCTOR, INFO_WIRE, SHIFT_WIRE_SIDES};
    let turns = |at: Pos, from: Dir| {
        let code = rules.wire_shape_code_of(world.get(at));
        if code >= 81 {
            return false;
        }
        let arms = crate::vanilla::wire_sides_of_code(code);
        let can_connect_up = rules.info(world.get(at.offset(Dir::Up))) & INFO_CONDUCTOR == 0;
        let facing = |dir| connecting_side_vanilla(rules, world, at, dir, can_connect_up);
        updated_shape(arms, from, facing) != arms
    };
    let Some(reader) = world.local_reader(pos) else {
        let connected = rules.info(world.get(pos)) >> SHIFT_WIRE_SIDES;
        return WIRE_SIDES.into_iter().enumerate().any(|(index, dir)| {
            let (side, from) = (pos.offset(dir), dir.opposite());
            if rules.info(world.get(side)) & INFO_WIRE != 0 {
                return turns(side, from);
            }
            connected & (1 << index) != 0
                && (turns(side.offset(Dir::Down), from) || turns(side.offset(Dir::Up), from))
        });
    };
    let info = |step: isize| rules.info(reader.states[reader.base.wrapping_add_signed(step)]);
    let connected = info(0) >> SHIFT_WIRE_SIDES;
    // As `WIRE_SIDES`; the arm back at us is the other of its pair.
    [-reader.row, reader.row, -1, 1].into_iter().enumerate().any(|(index, step)| {
        let dir = WIRE_SIDES[index];
        let beside = info(step);
        if beside & INFO_WIRE != 0 {
            // Dust with an arm to us keeps it, and only a cross looks further.
            let arms = (beside >> SHIFT_WIRE_SIDES) & 0b1111;
            let settled = arms & (1 << (index ^ 1)) != 0 && arms != 0b1111;
            return !settled && turns(pos.offset(dir), dir.opposite());
        }
        connected & (1 << index) != 0
            && [(Dir::Down, -reader.layer), (Dir::Up, reader.layer)].into_iter().any(
                |(vertical, layer)| {
                    info(step + layer) & INFO_WIRE != 0
                        && turns(pos.offset(dir).offset(vertical), dir.opposite())
                },
            )
    })
}

/// Dust in a saved world with arms its neighbours do not justify. It keeps them,
/// whatever its power does, until the first shape update.
#[cfg(feature = "live-wire-plans")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct BentWire {
    arms: [WireSide; 4],
    facing: [WireSide; 4],
}

#[cfg(feature = "live-wire-plans")]
impl BentWire {
    /// The wire at `pos`, if a shape update from above would change it.
    pub(crate) fn find(
        rules: &crate::vanilla::VanillaRules,
        world: &World,
        pos: Pos,
        shape_code: u8,
    ) -> Option<Self> {
        let can_connect_up =
            rules.info(world.get(pos.offset(Dir::Up))) & crate::vanilla::INFO_CONDUCTOR == 0;
        let arms = crate::vanilla::wire_sides_of_code(shape_code);
        let facing =
            WIRE_SIDES.map(|dir| connecting_side_vanilla(rules, world, pos, dir, can_connect_up));
        (spread(arms, facing) != arms).then_some(Self { arms, facing })
    }

    /// Give the wire a shape update. The code of its new shape, if that changed.
    pub(crate) fn update(&mut self, from: Dir) -> Option<u8> {
        if from == Dir::Down {
            return None;
        }
        let facing = self.facing;
        let arms = updated_shape(self.arms, from, |dir| {
            facing[side_index(dir).expect("a horizontal face")]
        });
        if arms == self.arms {
            return None;
        }
        self.arms = arms;
        Some(crate::vanilla::wire_shape_code(arms))
    }
}

/// Preview toggling one horizontal neighbor (`from` relative to `wire_pos`)
/// between `off_state` and `on_state` using vanilla's exact `on_shape_update`
/// rules without mutating `world`.
///
/// Returns `Some((shape_off, shape_on, off_connected))` only when:
/// - toggling is strictly reversible,
/// - neither state turns the wire into an unconnected dot,
/// - all 3 other horizontal sides of `wire_pos` are identical in both states,
/// - the side toward `from` is never `WireSide::Up`, and
/// - all 16 power states exist for both `shape_off` and `shape_on`.
#[cfg(feature = "live-wire-plans")]
pub(crate) fn preview_wire_shape_toggle(
    rules: &crate::vanilla::VanillaRules,
    world: &World,
    wire_pos: Pos,
    from: Dir,
    off_state: StateId,
    on_state: StateId,
    currently_on: bool,
) -> Option<(u8, u8, bool)> {
    use crate::vanilla::{INFO_CONDUCTOR, INFO_STURDY_UP, INFO_WIRE};
    let index = side_index(from)?;
    let (_, current) = rules.wire_shape(world, wire_pos)?;
    let can_connect_up =
        rules.info(world.get(wire_pos.offset(Dir::Up))) & INFO_CONDUCTOR == 0;

    let side_with = |dir: Dir, override_state: StateId| -> WireSide {
        let side = wire_pos.offset(dir);
        let side_state = if dir == from {
            override_state
        } else {
            world.get(side)
        };
        let side_info = rules.info(side_state);
        let climbs = can_connect_up
            && (side_info & INFO_STURDY_UP != 0)
            && (rules.info(world.get(side.offset(Dir::Up))) & INFO_WIRE != 0);
        if climbs {
            if rules.sturdy_face(side_state, dir.opposite()) {
                WireSide::Up
            } else {
                WireSide::Side
            }
        } else if !rules.wire_connects(side_state, dir)
            && ((side_info & INFO_CONDUCTOR != 0)
                || (rules.info(world.get(side.offset(Dir::Down))) & INFO_WIRE == 0))
        {
            WireSide::None
        } else {
            WireSide::Side
        }
    };

    let apply_update = |cur: [WireSide; 4], override_state: StateId| -> [WireSide; 4] {
        let is_cross = cur.iter().all(|s| s.connected());
        let side = side_with(from, override_state);
        if side.connected() == cur[index].connected() && !is_cross {
            let mut sides = cur;
            sides[index] = side;
            sides
        } else {
            let was_dot = cur.iter().all(|s| !s.connected());
            let mut sides = [WireSide::None; 4];
            for (i, &dir) in WIRE_SIDES.iter().enumerate() {
                sides[i] = side_with(dir, override_state);
            }
            if was_dot && sides.iter().all(|s| !s.connected()) {
                return sides;
            }
            let [north, south, west, east] = sides;
            let no_ns = !north.connected() && !south.connected();
            let no_we = !west.connected() && !east.connected();
            if !west.connected() && no_ns {
                sides[2] = WireSide::Side;
            }
            if !east.connected() && no_ns {
                sides[3] = WireSide::Side;
            }
            if !north.connected() && no_we {
                sides[0] = WireSide::Side;
            }
            if !south.connected() && no_we {
                sides[1] = WireSide::Side;
            }
            sides
        }
    };

    let (sides_off, sides_on, back) = if currently_on {
        let s_off = apply_update(current, off_state);
        let s_back = apply_update(s_off, on_state);
        (s_off, current, s_back)
    } else {
        let s_on = apply_update(current, on_state);
        let s_back = apply_update(s_on, off_state);
        (current, s_on, s_back)
    };
    if back != current {
        return None;
    }
    if !sides_off.iter().any(|s| s.connected()) || !sides_on.iter().any(|s| s.connected()) {
        return None;
    }
    if sides_off[index] == WireSide::Up || sides_on[index] == WireSide::Up {
        return None;
    }
    for i in 0..4 {
        if i != index && sides_off[i] != sides_on[i] {
            // An adjacent auto-extended side changing when it faces pure air
            // affects no signal conduction or neighbor — only this wire's
            // visual shape_code, which CompiledTickEngine syncs bit-for-bit.
            if world.get(wire_pos.offset(WIRE_SIDES[i])) != StateId::AIR {
                return None;
            }
        }
    }
    let st_off = rules.wire_with_shape(0, sides_off)?;
    let st_on = rules.wire_with_shape(0, sides_on)?;
    let code_off = rules.wire_shape_code_of(st_off);
    let code_on = rules.wire_shape_code_of(st_on);
    if !rules.has_all_wire_powers(code_off) || !rules.has_all_wire_powers(code_on) {
        return None;
    }
    Some((code_off, code_on, sides_off[index].connected()))
}

/// Demand-driven connectedness for the concrete vanilla rules. The public
/// `WireWorld` trait does not promise pure queries, so its generic full-shape
/// operation deliberately retains its original calls and order.
pub(crate) fn connects_toward(
    rules: &crate::vanilla::VanillaRules,
    world: &World,
    pos: Pos,
    current: [WireSide; 4],
    toward: Dir,
) -> bool {
    connects_toward_fast(
        rules,
        world,
        pos,
        current.iter().any(|side| side.connected()),
        toward,
    )
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn side_connected_cursor(
    rules: &crate::vanilla::VanillaRules,
    pinfo: &[u32],
    states: &[StateId],
    base: usize,
    layer: isize,
    step: isize,
    dir: Dir,
    can_connect_up: bool,
) -> bool {
    use crate::vanilla::{INFO_CONDUCTOR, INFO_STURDY_UP, INFO_WIRE};
    let side_idx = base.wrapping_add_signed(step);
    let side_state = states[side_idx];
    if side_state == StateId::AIR {
        let down_state = states[side_idx.wrapping_add_signed(-layer)];
        return down_state != StateId::AIR
            && (pinfo.get(down_state.raw() as usize).copied().unwrap_or(0) & INFO_WIRE != 0);
    }
    if rules.wire_connects(side_state, dir) {
        return true;
    }
    let side_info = pinfo.get(side_state.raw() as usize).copied().unwrap_or(0);
    if can_connect_up && (side_info & INFO_STURDY_UP != 0) {
        let up_state = states[side_idx.wrapping_add_signed(layer)];
        if pinfo.get(up_state.raw() as usize).copied().unwrap_or(0) & INFO_WIRE != 0 {
            return true;
        }
    }
    if side_info & INFO_CONDUCTOR == 0 {
        let down_state = states[side_idx.wrapping_add_signed(-layer)];
        if pinfo.get(down_state.raw() as usize).copied().unwrap_or(0) & INFO_WIRE != 0 {
            return true;
        }
    }
    false
}

#[inline]
pub(crate) fn connects_toward_fast(
    rules: &crate::vanilla::VanillaRules,
    world: &World,
    pos: Pos,
    has_stored_conn: bool,
    toward: Dir,
) -> bool {
    if rules.has_power_info() {
        if !crate::diagnostics::trace_side_enabled() {
            if let Some(reader) = world.local_reader(pos) {
                let pinfo = rules.power_info_slice();
                let states = reader.states;
                let base = reader.base;
                let row = reader.row;
                let layer = reader.layer;
                let up_state = states[base.wrapping_add_signed(layer)];
                let can_connect_up =
                    pinfo.get(up_state.raw() as usize).copied().unwrap_or(0)
                        & crate::vanilla::INFO_CONDUCTOR
                        == 0;
                let step_of = |d: Dir| -> isize {
                    match d {
                        Dir::North => -row,
                        Dir::South => row,
                        Dir::West => -1,
                        Dir::East => 1,
                        _ => 0,
                    }
                };
                let (p0, p1, opp) = match toward {
                    Dir::North => (Dir::West, Dir::East, Dir::South),
                    Dir::South => (Dir::West, Dir::East, Dir::North),
                    Dir::West => (Dir::North, Dir::South, Dir::East),
                    Dir::East => (Dir::North, Dir::South, Dir::West),
                    _ => return false,
                };
                if side_connected_cursor(
                    rules,
                    pinfo,
                    states,
                    base,
                    layer,
                    step_of(toward),
                    toward,
                    can_connect_up,
                ) {
                    return true;
                }
                if side_connected_cursor(
                    rules,
                    pinfo,
                    states,
                    base,
                    layer,
                    step_of(p0),
                    p0,
                    can_connect_up,
                ) || side_connected_cursor(
                    rules,
                    pinfo,
                    states,
                    base,
                    layer,
                    step_of(p1),
                    p1,
                    can_connect_up,
                ) {
                    return false;
                }
                return has_stored_conn
                    || side_connected_cursor(
                        rules,
                        pinfo,
                        states,
                        base,
                        layer,
                        step_of(opp),
                        opp,
                        can_connect_up,
                    );
            }
        }
        let can_connect_up =
            rules.info(world.get(pos.offset(Dir::Up))) & crate::vanilla::INFO_CONDUCTOR == 0;
        connected_toward_flag(has_stored_conn, toward, |dir| {
            connecting_side_vanilla(rules, world, pos, dir, can_connect_up)
        })
    } else {
        let can_connect_up = !rules.conductor(world, pos.offset(Dir::Up));
        connected_toward_flag(has_stored_conn, toward, |dir| {
            connecting_side(rules, world, pos, dir, can_connect_up)
        })
    }
}

#[cfg(test)]
fn connected_toward_by(
    current: [WireSide; 4],
    toward: Dir,
    raw_side: impl FnMut(Dir) -> WireSide,
) -> bool {
    connected_toward_flag(current.iter().any(|side| side.connected()), toward, raw_side)
}

#[inline]
fn connected_toward_flag(
    has_stored_conn: bool,
    toward: Dir,
    mut raw_side: impl FnMut(Dir) -> WireSide,
) -> bool {
    let perpendicular = match toward {
        Dir::North | Dir::South => [Dir::West, Dir::East],
        Dir::West | Dir::East => [Dir::North, Dir::South],
        _ => return false,
    };
    if raw_side(toward).connected() {
        return true;
    }
    if perpendicular.into_iter().any(|dir| raw_side(dir).connected()) {
        return false;
    }
    // With no perpendicular connection, symmetry fills this side unless the
    // stored state was a dot and every raw side remains disconnected.
    has_stored_conn || raw_side(toward.opposite()).connected()
}

/// `getIncomingWireSignal`: the strongest neighbouring wire, minus one.
pub(crate) fn incoming(rules: &dyn WireWorld, world: &World, pos: Pos) -> u8 {
    let mut best = 0u8;
    let covered = rules.conductor(world, pos.offset(Dir::Up));
    for dir in [Dir::North, Dir::South, Dir::West, Dir::East] {
        let side = pos.offset(dir);
        if let Some(power) = rules.wire_power(world, side) {
            best = best.max(power);
        }
        if rules.conductor(world, side) {
            if !covered {
                if let Some(power) = rules.wire_power(world, side.offset(Dir::Up)) {
                    best = best.max(power);
                }
            }
        } else if let Some(power) = rules.wire_power(world, side.offset(Dir::Down)) {
            best = best.max(power);
        }
    }
    best.saturating_sub(1)
}

/// The iteration order of a fresh Java `HashSet<BlockPos>` holding `pos` and
/// its six neighbours, inserted as vanilla inserts them (`pos`, then
/// `Direction.values()`): 16 buckets, index `(h ^ (h >>> 16)) & 15` over
/// `Vec3i.hashCode()` = `(y + z·31)·31 + x`, chains appended, iterated bucket
/// by bucket.
pub fn java_hash_order(pos: Pos, origin: Pos) -> Vec<Pos> {
    java_hash_order_array(pos, origin).to_vec()
}

#[inline(always)]
fn java_hash_bucket(hash: i32) -> u8 {
    ((hash ^ (((hash as u32) >> 16) as i32)) & 15) as u8
}

/// Branchless 16-comparator optimal sorting network for 7 packed `(bucket << 3) | idx` bytes.
/// Because `idx` is `0..7` in insertion order, ascending sort is automatically stable.
#[inline(always)]
fn sort7_u8(a: &mut [u8; 7]) {
    macro_rules! cswap {
        ($i:expr, $j:expr) => {{
            let x = a[$i];
            let y = a[$j];
            a[$i] = x.min(y);
            a[$j] = x.max(y);
        }};
    }
    cswap!(0, 6); cswap!(2, 3); cswap!(4, 5);
    cswap!(0, 2); cswap!(1, 4); cswap!(3, 6);
    cswap!(0, 1); cswap!(2, 5); cswap!(3, 4);
    cswap!(1, 2); cswap!(4, 6);
    cswap!(2, 3); cswap!(4, 5);
    cswap!(1, 2); cswap!(3, 4); cswap!(5, 6);
}

/// Pack the 7 Java `HashSet` neighbor centers into 21 bits (`7 × 3` bits):
/// `0 = self, 1 = Down, 2 = Up, 3 = North, 4 = South, 5 = West, 6 = East`.
///
/// For 97.1% of positions (`(h0 as u16) in 961..=64574`), adding `±1`, `±31`,
/// and `±961` cannot carry/borrow into bit 16 of `h0`, so `h >>> 16` is
/// identical across all 7 hashes and `31 ≡ -1 (mod 16)`, `961 ≡ +1 (mod 16)`
/// collapse the 7 centers into 3 distinct buckets `{0}`, `{1,4,6}`, `{2,3,5}`
/// sorted in 8 branchless instructions without `sort7_u8`.
#[inline]
pub(crate) fn java_hash_order_packed(pos: Pos, origin: Pos) -> u32 {
    const fn pack7(v: [u32; 7]) -> u32 {
        v[0] | (v[1] << 3)
            | (v[2] << 6)
            | (v[3] << 9)
            | (v[4] << 12)
            | (v[5] << 15)
            | (v[6] << 18)
    }
    // Indexed by `((a < b) as usize) | (((b < c) as usize) << 1) | (((a < c) as usize) << 2)`:
    //   0b000: c < b < a -> [2, 3, 5, 1, 4, 6, 0]
    //   0b001: c < a < b -> [2, 3, 5, 0, 1, 4, 6]
    //   0b010: b < c < a -> [1, 4, 6, 2, 3, 5, 0]
    //   0b101: a < c < b -> [0, 2, 3, 5, 1, 4, 6]
    //   0b110: b < a < c -> [1, 4, 6, 0, 2, 3, 5]
    //   0b111: a < b < c -> [0, 1, 4, 6, 2, 3, 5]
    const FAST_ORDERS: [u32; 8] = [
        pack7([2, 3, 5, 1, 4, 6, 0]),
        pack7([2, 3, 5, 0, 1, 4, 6]),
        pack7([1, 4, 6, 2, 3, 5, 0]),
        0,
        0,
        pack7([0, 2, 3, 5, 1, 4, 6]),
        pack7([1, 4, 6, 0, 2, 3, 5]),
        pack7([0, 1, 4, 6, 2, 3, 5]),
    ];

    let x = pos.x.wrapping_add(origin.x);
    let y = pos.y.wrapping_add(origin.y);
    let z = pos.z.wrapping_add(origin.z);
    // `Vec3i.hashCode()` = (y + z * 31) * 31 + x = 31*y + 961*z + x.
    let h0 = y.wrapping_add(z.wrapping_mul(31)).wrapping_mul(31).wrapping_add(x);
    if (h0 as u16).wrapping_sub(961) <= (u16::MAX - 1922) {
        let hi = ((h0 as u32) >> 16) & 15;
        let lo = (h0 as u32) & 15;
        let a = lo ^ hi;
        let b = ((lo + 1) & 15) ^ hi;
        let c = (lo.wrapping_sub(1) & 15) ^ hi;
        let key = usize::from(a < b) | (usize::from(b < c) << 1) | (usize::from(a < c) << 2);
        return FAST_ORDERS[key];
    }
    java_hash_order_packed_slow(h0)
}

#[cold]
#[inline(never)]
fn java_hash_order_packed_slow(h0: i32) -> u32 {
    let mut keys = [
        (java_hash_bucket(h0) << 3),
        (java_hash_bucket(h0.wrapping_sub(31)) << 3) | 1,  // Down
        (java_hash_bucket(h0.wrapping_add(31)) << 3) | 2,  // Up
        (java_hash_bucket(h0.wrapping_sub(961)) << 3) | 3, // North
        (java_hash_bucket(h0.wrapping_add(961)) << 3) | 4, // South
        (java_hash_bucket(h0.wrapping_sub(1)) << 3) | 5,   // West
        (java_hash_bucket(h0.wrapping_add(1)) << 3) | 6,   // East
    ];
    sort7_u8(&mut keys);
    u32::from(keys[0] & 7)
        | (u32::from(keys[1] & 7) << 3)
        | (u32::from(keys[2] & 7) << 6)
        | (u32::from(keys[3] & 7) << 9)
        | (u32::from(keys[4] & 7) << 12)
        | (u32::from(keys[5] & 7) << 15)
        | (u32::from(keys[6] & 7) << 18)
}

#[inline]
pub(crate) fn java_hash_order_array(pos: Pos, origin: Pos) -> [Pos; 7] {
    let packed = java_hash_order_packed(pos, origin);
    let pts = [
        pos,
        Pos::new(pos.x, pos.y - 1, pos.z),
        Pos::new(pos.x, pos.y + 1, pos.z),
        Pos::new(pos.x, pos.y, pos.z - 1),
        Pos::new(pos.x, pos.y, pos.z + 1),
        Pos::new(pos.x - 1, pos.y, pos.z),
        Pos::new(pos.x + 1, pos.y, pos.z),
    ];
    [
        pts[(packed & 7) as usize],
        pts[((packed >> 3) & 7) as usize],
        pts[((packed >> 6) & 7) as usize],
        pts[((packed >> 9) & 7) as usize],
        pts[((packed >> 12) & 7) as usize],
        pts[((packed >> 15) & 7) as usize],
        pts[((packed >> 18) & 7) as usize],
    ]
}

/// `DefaultRedstoneWireEvaluator.updatePowerStrength` for the wire at `pos`.
pub fn update_power_strength(rules: &dyn WireWorld, ctx: &mut TickCtx<'_>, pos: Pos, current: u8) {
    update_power_strength_with(rules, ctx, pos, current, Dir::Up, |w, p| {
        incoming(rules, w, p)
    });
}

/// Dust without a floor breaks and drops itself. Returns whether it did.
///
/// Vanilla asks on every update; the answer can only change with the block
/// below, which always tells the dust, so the engine asks when it does.
#[inline]
fn pops_off<R: WireWorld>(rules: &R, ctx: &mut TickCtx<'_>, pos: Pos) -> bool {
    if rules.wire_floor(ctx, pos.offset(Dir::Down)) {
        return false;
    }
    ctx.pop_item(pos, "minecraft:redstone");
    ctx.set(pos, StateId::AIR);
    true
}

#[cold]
#[inline(never)]
pub(crate) fn update_power_strength_concrete<R: WireWorld>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    current: u8,
    from: Dir,
) {
    update_power_strength_with(rules, ctx, pos, current, from, |w, p| {
        rules.incoming_signal(w, p)
    });
}

#[inline]
fn update_power_strength_with<R: WireWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    current: u8,
    from: Dir,
    incoming_fn: impl FnOnce(&World, Pos) -> u8,
) {
    if ctx.item_entities.wire_orientation.is_some() {
        update_isolated(rules, ctx, pos, current, from);
        return;
    }
    #[cfg(feature = "live-wire-plans")]
    let planned = rules.live_target(ctx.world, ctx.comparator_out, pos);
    #[cfg(not(feature = "live-wire-plans"))]
    let planned: Option<u8> = None;
    let target = planned.unwrap_or_else(|| {
        let block = rules.block_signal(ctx, pos);
        if block == 15 {
            15
        } else {
            block.max(incoming_fn(ctx.world, pos))
        }
    });
    if target == current {
        return;
    }
    if let Some(state) = rules.wire_with_power(ctx.world, pos, target) {
        // setBlock flag 2: no neighbour updates, but the shape pass still
        // runs — which is how an observer watching dust sees the change.
        if rules.turns_dust(ctx.world, pos) {
            ctx.set_shape_only(pos, state);
        } else {
            ctx.set_wire_power_only(pos, state);
        }
    }
    // Seven updateNeighborsAt entries, in the HashSet's iteration order.
    if crate::diagnostics::trace_updates_enabled() {
        for p in java_hash_order_array(pos, rules.hash_origin()) {
            ctx.update_neighbors_at(p);
        }
    } else {
        let order = java_hash_order_packed(pos, rules.hash_origin());
        ctx.updates
            .push(crate::behaviour::UpdateEntry::wire_neighbors(pos, order));
    }
}

/// 24w33a ExperimentalRedstoneWireEvaluator for a single isolated wire.
/// Power comes entirely from direct block inputs. Notify only the connected
/// horizontal faces and the supporting block. Each receiving conductor sends
/// the update to its five remaining neighbours, excluding the original wire.
fn update_isolated<R: WireWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    current: u8,
    from: Dir,
) {
    // The import guard catches networks already present in the save. A
    // later place_block call can create one, including a diagonal step.
    for dir in WIRE_SIDES {
        let next = pos.offset(dir);
        if [next, next.offset(Dir::Up), next.offset(Dir::Down)]
            .iter()
            .any(|&p| rules.wire_power(ctx.world, p).is_some())
        {
            ctx.item_entities.refusal = Some(format!(
                "minecraft:redstone_experiments at {pos:?} requires isolated wires"
            ));
            return;
        }
    }
    let target = rules.block_signal(ctx, pos);
    if target == current {
        return;
    }
    let Some(state) = rules.wire_with_power(ctx.world, pos, target) else {
        return;
    };
    ctx.set_shape_only(pos, state);
    let Some((_, sides)) = rules.wire_shape(ctx.world, pos) else {
        return;
    };
    // Orientation orders back, front, the two sides, down, up. The save
    // has no RNG state for side bias or a vertical input's horizontal axis.
    // Use a separate seeded stream for those choices.
    let roll = ctx
        .item_entities
        .wire_orientation
        .as_mut()
        .unwrap()
        .next_int(8) as usize;
    let back = side_index(from).map_or(WIRE_SIDES[roll / 2], |_| from);
    let side = if matches!(back, Dir::North | Dir::South) {
        Dir::West
    } else {
        Dir::North
    };
    let side = if roll & 1 == 0 { side } else { side.opposite() };
    let order = [
        back,
        back.opposite(),
        side,
        side.opposite(),
        Dir::Down,
        Dir::Up,
    ];
    for dir in order {
        if dir != Dir::Down && !side_index(dir).is_some_and(|i| sides[i].connected()) {
            continue;
        }
        let adjacent = pos.offset(dir);
        ctx.notify(adjacent, dir.opposite());
        if rules.conductor(ctx.world, adjacent) {
            for outward in order {
                if outward != dir.opposite() {
                    ctx.notify(adjacent.offset(outward), outward.opposite());
                }
            }
        }
    }
}

/// `RedStoneWireBlock.updateNeighborsOfNeighboringWires`: every horizontal
/// neighbour that is itself dust gets an update pass, and so does the dust one
/// step up or down from that neighbour — up when the neighbour conducts, down
/// when it does not, which is exactly how dust follows a staircase.
pub fn update_neighbours_of_neighbouring_wires(
    rules: &dyn WireWorld,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
) {
    // `Direction.Plane.HORIZONTAL` order — clockwise, not `values()` order.
    const HORIZONTAL: [Dir; 4] = [Dir::North, Dir::East, Dir::South, Dir::West];
    for dir in HORIZONTAL {
        check_corner_change_at(rules, ctx, pos.offset(dir));
    }
    for dir in HORIZONTAL {
        let side = pos.offset(dir);
        let step = if rules.conductor(ctx.world, side) {
            Dir::Up
        } else {
            Dir::Down
        };
        check_corner_change_at(rules, ctx, side.offset(step));
    }
}

/// `checkCornerChangeAt`: an update pass, but only if that position is dust.
fn check_corner_change_at(rules: &dyn WireWorld, ctx: &mut TickCtx<'_>, pos: Pos) {
    if rules.wire_power(ctx.world, pos).is_some() {
        ctx.update_neighbors_at(pos);
    }
}

/// Redstone dust. One instance per wire state; the connection shape comes from
/// the structure and is not recomputed (documented limitation — a piston
/// rearranging blocks beside dust would change shapes in vanilla).
pub struct Wire<R: WireWorld + Clone> {
    /// This state's power level.
    pub power_level: u8,
    /// The world rules.
    pub rules: R,
}

/// Stateless, zero-allocation falling-edge compressor for vanilla redstone dust.
///
/// When a connected lit wire component (`<= 48` cells) loses all external power
/// sources and has zero watching observers and zero reading comparators, vanilla's
/// `15->13->11->...->1` intermediate steps are 100% unobservable to repeaters,
/// torches, lamps, and pistons (every cell stays `powered > 0` and every cell
/// still drops `1->0` in exact vanilla wave order on the very next pass).
///
/// Clamping downstream lit cells straight to `power = 1` and dropping the head
/// cell to `0` collapses quadratic `O(L^2)` falling waves into a single `O(L)`
/// `1->0` vanilla pass with zero cache memory or invalidation overhead.
#[inline(never)]
fn try_compress_falling_edge(
    rules: &crate::vanilla::VanillaRules,
    ctx: &mut TickCtx<'_>,
    start_pos: Pos,
    start_idx: usize,
    row: isize,
    layer: isize,
) -> bool {
    use crate::behaviour::{
        CHUNK_HAS_COMPARATOR, CHUNK_HAS_WIRE_SHAPE_WATCHER, FLAG_SHAPE_WATCHES_WIRE_POWER,
    };
    use crate::vanilla::{INFO_COMPARATOR, INFO_CONDUCTOR, INFO_LIT_WIRE, SHIFT_LEVEL};

    #[cfg(feature = "live-wire-plans")]
    if ctx.world.is_hybrid_tracking() {
        return false;
    }
    let Some(table) = ctx.behaviours else {
        return false;
    };
    if table.has_custom || !rules.has_power_info() {
        return false;
    }

    const MAX_CELLS: usize = 128;
    let pinfo = rules.power_info_slice();
    let rules_ptr = pinfo.as_ptr() as usize;
    if ctx.world.memo_wire_compress_failed(rules_ptr, start_idx) {
        return false;
    }
    let meta_ver = table.chunk_meta_version();
    let orth_steps: [isize; 6] = [-layer, layer, -row, row, -1, 1];
    let horiz: [(isize, i32, i32); 4] = [
        (-row, 0, -1),
        (row, 0, 1),
        (-1, -1, 0),
        (1, 1, 0),
    ];

    let mut visited_pos = [start_pos; MAX_CELLS];
    let mut visited_idx = [0usize; MAX_CELLS];
    let mut visited_state1 = [StateId::AIR; MAX_CELLS];
    let mut visited_oldp = [0u8; MAX_CELLS];
    let mut len = 1usize;
    visited_idx[0] = start_idx;

    let mut failed = false;
    {
        let states = ctx.world.raw_states();
        let st0 = states[start_idx];
        let Some(s1_0) = rules.wire_with_power_state(st0, 1) else {
            return false;
        };
        visited_state1[0] = s1_0;
        visited_oldp[0] = ((pinfo[st0.raw() as usize] >> SHIFT_LEVEL) & 15) as u8;

        // Fast-reject 1-block wires (or wires with zero lit-wire neighbors of
        // power >= 2) BEFORE paying for observer/comparator/external-power checks!
        let up0_st = states[start_idx.wrapping_add_signed(layer)];
        let cov0 = (pinfo.get(up0_st.raw() as usize).copied().unwrap_or(0) & INFO_CONDUCTOR) != 0;
        let mut has_compress_target = false;
        for &(hstep, _, _) in &horiz {
            let sidx = start_idx.wrapping_add_signed(hstep);
            let si = pinfo.get(states[sidx].raw() as usize).copied().unwrap_or(0);
            if (si & INFO_LIT_WIRE) != 0 && ((si >> SHIFT_LEVEL) & 15) >= 2 {
                has_compress_target = true;
                break;
            }
            if !cov0 {
                let usi = pinfo
                    .get(states[sidx.wrapping_add_signed(layer)].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                if (usi & INFO_LIT_WIRE) != 0 && ((usi >> SHIFT_LEVEL) & 15) >= 2 {
                    has_compress_target = true;
                    break;
                }
            }
            if (si & INFO_CONDUCTOR) == 0 {
                let dsi = pinfo
                    .get(states[sidx.wrapping_add_signed(-layer)].raw() as usize)
                    .copied()
                    .unwrap_or(0);
                if (dsi & INFO_LIT_WIRE) != 0 && ((dsi >> SHIFT_LEVEL) & 15) >= 2 {
                    has_compress_target = true;
                    break;
                }
            }
        }
        if !has_compress_target {
            return false;
        }

        let mut head = 0usize;
        'bfs: while head < len {
            let u_pos = visited_pos[head];
            let u_idx = visited_idx[head];
            head += 1;

            if head > 1
                && (ctx.world.local_reader(u_pos).is_none() || !ctx.world.in_sim_bounds(u_pos))
            {
                failed = true;
                break 'bfs;
            }

            // 1. Check for any watching observer on the 6 orthogonal faces.
            if (ctx.world.orth_listener_bits_interior(meta_ver, u_pos)
                & CHUNK_HAS_WIRE_SHAPE_WATCHER)
                != 0
            {
                for &os in &orth_steps {
                    let ns = states[u_idx.wrapping_add_signed(os)];
                    if ns != StateId::AIR
                        && (table.flags_of(ns) & FLAG_SHAPE_WATCHES_WIRE_POWER) != 0
                    {
                        failed = true;
                        break 'bfs;
                    }
                }
            }

            let known = ctx.world.memo_wire_plan_get(rules_ptr, u_idx);
            if !matches!(known, Some((_, _, false))) && turns_dust_vanilla(rules, ctx.world, u_pos)
            {
                failed = true;
                break 'bfs;
            }

            // 2. Check for any comparator directly adjacent or reading through an
            //    adjacent conductor block (skipped in O(1) when zero comparators
            //    exist in the surrounding 2×2×2 subchunk neighborhood!).
            if (ctx.world.radius2_listener_bits_interior(meta_ver, u_pos) & CHUNK_HAS_COMPARATOR)
                != 0
            {
                for (oi, &os) in orth_steps.iter().enumerate() {
                    let nidx = u_idx.wrapping_add_signed(os);
                    let ns = states[nidx];
                    if ns == StateId::AIR {
                        continue;
                    }
                    let ni = pinfo.get(ns.raw() as usize).copied().unwrap_or(0);
                    if ni & INFO_COMPARATOR != 0 {
                        failed = true;
                        break 'bfs;
                    }
                    if ni & INFO_CONDUCTOR != 0 {
                        let opp = oi ^ 1;
                        for (ci, &cs) in orth_steps.iter().enumerate() {
                            if ci == opp {
                                continue;
                            }
                            let cs_st = states[nidx.wrapping_add_signed(cs)];
                            if cs_st != StateId::AIR
                                && (pinfo.get(cs_st.raw() as usize).copied().unwrap_or(0)
                                    & INFO_COMPARATOR)
                                    != 0
                            {
                                failed = true;
                                break 'bfs;
                            }
                        }
                    }
                }
            }

            // 3. Check external non-wire power feeding `u_pos`: any live source
            //    means this is NOT a pure drop-to-0 falling edge.
            if !ctx.world.no_non_wire_power_near_interior(rules_ptr, u_pos) {
                match rules.block_signal_cursor(ctx.world, ctx.comparator_out, u_pos) {
                    Some(0) => {}
                    _ => {
                        failed = true;
                        break 'bfs;
                    }
                }
            }

            // 4. Discover connected lit wire neighbors (exact vanilla connectivity).
            let up_st = states[u_idx.wrapping_add_signed(layer)];
            let covered = (pinfo.get(up_st.raw() as usize).copied().unwrap_or(0) & INFO_CONDUCTOR)
                != 0;
            for &(hstep, dx, dz) in &horiz {
                let side_idx = u_idx.wrapping_add_signed(hstep);
                let side_st = states[side_idx];
                let side_info = pinfo.get(side_st.raw() as usize).copied().unwrap_or(0);
                let side_solid = (side_info & INFO_CONDUCTOR) != 0;

                // Same-level neighbor.
                if side_info & INFO_LIT_WIRE != 0
                    && !visited_idx[..len].contains(&side_idx) {
                        if len >= MAX_CELLS {
                            failed = true;
                            break 'bfs;
                        }
                        let Some(s1) = rules.wire_with_power_state(side_st, 1) else {
                            failed = true;
                            break 'bfs;
                        };
                        visited_pos[len] = Pos::new(u_pos.x + dx, u_pos.y, u_pos.z + dz);
                        visited_idx[len] = side_idx;
                        visited_state1[len] = s1;
                        visited_oldp[len] = ((side_info >> SHIFT_LEVEL) & 15) as u8;
                        len += 1;
                    }
                // Step-up neighbor (wire atop adjacent block when `u` isn't covered).
                if !covered {
                    let up_side_idx = side_idx.wrapping_add_signed(layer);
                    let up_side_st = states[up_side_idx];
                    let up_side_info = pinfo.get(up_side_st.raw() as usize).copied().unwrap_or(0);
                    if (up_side_info & INFO_LIT_WIRE) != 0
                        && !visited_idx[..len].contains(&up_side_idx)
                    {
                        if len >= MAX_CELLS {
                            failed = true;
                            break 'bfs;
                        }
                        let Some(s1) = rules.wire_with_power_state(up_side_st, 1) else {
                            failed = true;
                            break 'bfs;
                        };
                        visited_pos[len] = Pos::new(u_pos.x + dx, u_pos.y + 1, u_pos.z + dz);
                        visited_idx[len] = up_side_idx;
                        visited_state1[len] = s1;
                        visited_oldp[len] = ((up_side_info >> SHIFT_LEVEL) & 15) as u8;
                        len += 1;
                    }
                }
                // Step-down neighbor (wire below adjacent non-conductor).
                if !side_solid {
                    let dn_side_idx = side_idx.wrapping_add_signed(-layer);
                    let dn_side_st = states[dn_side_idx];
                    let dn_side_info = pinfo.get(dn_side_st.raw() as usize).copied().unwrap_or(0);
                    if (dn_side_info & INFO_LIT_WIRE) != 0
                        && !visited_idx[..len].contains(&dn_side_idx)
                    {
                        if len >= MAX_CELLS {
                            failed = true;
                            break 'bfs;
                        }
                        let Some(s1) = rules.wire_with_power_state(dn_side_st, 1) else {
                            failed = true;
                            break 'bfs;
                        };
                        visited_pos[len] = Pos::new(u_pos.x + dx, u_pos.y - 1, u_pos.z + dz);
                        visited_idx[len] = dn_side_idx;
                        visited_state1[len] = s1;
                        visited_oldp[len] = ((dn_side_info >> SHIFT_LEVEL) & 15) as u8;
                        len += 1;
                    }
                }
            }
        }
    }

    if failed {
        for &idx in &visited_idx[..len] {
            ctx.world.memo_wire_compress_mark_failed(rules_ptr, idx);
        }
        return false;
    }

    if len <= 1 {
        return false;
    }

    // Clamp every downstream lit cell in `visited[1..len]` directly to `power=1`
    // (staying lit -> zero `power_chunks` or `bool_power_gen` mutation).
    let (states_mut, dirty_pages, _, _, _, _) = ctx.world.raw_states_and_dirty_wire_mut();
    let track_dirty = !dirty_pages.is_empty();
    let mut clamped_any = false;
    for i in 1..len {
        if visited_oldp[i] > 1 {
            let idx = visited_idx[i];
            states_mut[idx] = visited_state1[i];
            if track_dirty {
                dirty_pages[idx >> 14] |= 1u64 << ((idx >> 8) & 63);
            }
            clamped_any = true;
        }
    }
    if clamped_any {
        ctx.world.bump_state_gen();
    }
    true
}

impl Wire<std::sync::Arc<crate::vanilla::VanillaRules>> {
    /// Vanilla-specialized neighbour callback with pre-resolved flat `world_idx`
    /// for instant `wire_settled` rejection and fused single-reader evaluation.
    #[inline]
    pub(crate) fn on_neighbor_changed_vanilla_at(
        &self,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        from: Dir,
        world_idx: usize,
    ) {
        if from == Dir::Down && pops_off(&self.rules, ctx, pos) {
            return;
        }
        if ctx.item_entities.wire_orientation.is_none()
            && !crate::diagnostics::tracing()
            && ctx.world.is_wire_settled(world_idx)
        {
            return;
        }
        self.on_neighbor_changed_vanilla_inner(ctx, pos, from, world_idx);
    }

    /// Vanilla-specialized neighbour callback that collapses eligible wire
    /// networks in O(N) before falling back to fused interior vanilla relaxation.
    #[inline]
    pub(crate) fn on_neighbor_changed_vanilla(
        &self,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        from: Dir,
    ) {
        if from == Dir::Down && pops_off(&self.rules, ctx, pos) {
            return;
        }
        self.on_neighbor_changed_vanilla_inner(ctx, pos, from, usize::MAX);
    }

    #[inline]
    fn on_neighbor_changed_vanilla_inner(
        &self,
        ctx: &mut TickCtx<'_>,
        pos: Pos,
        from: Dir,
        world_idx: usize,
    ) {
        #[cfg(feature = "live-wire-plans")]
        if ctx.world.wire_nets_should_try()
            && ctx.item_entities.wire_orientation.is_none()
            && ctx.log.is_none()
            && !ctx.is_recording_updates()
            && !crate::diagnostics::tracing()
            && crate::wire_net::try_collapse(self.rules.as_ref(), ctx, pos)
        {
            return;
        }
        #[cfg(feature = "live-wire-plans")]
        let live_active = ctx.world.live_wire_plans_active();
        #[cfg(not(feature = "live-wire-plans"))]
        let live_active = false;
        if !live_active && ctx.item_entities.wire_orientation.is_none() {
            let rules = self.rules.as_ref();
            if let Some((target, base, row, layer, has_watcher)) = rules.wire_target_interior_at(
                ctx.world,
                ctx.comparator_out,
                ctx.behaviours,
                pos,
                self.power_level,
                world_idx,
            ) {
                if target == self.power_level {
                    ctx.world.mark_wire_settled(base);
                    return;
                }
                let mut final_target = target;
                if self.power_level >= 3
                    && target < self.power_level
                    && !has_watcher
                    && !ctx.boundary
                    && ctx.log.is_none()
                    && !ctx.is_recording_updates()
                    && !crate::diagnostics::tracing()
                    && try_compress_falling_edge(rules, ctx, pos, base, row, layer)
                {
                    final_target = 0;
                }
                let cur_state = ctx.world.raw_states()[base];
                if let Some(new_state) = rules.wire_with_power_state(cur_state, final_target) {
                    let power_crossed = (self.power_level == 0) != (final_target == 0);
                    if has_watcher && turns_dust_vanilla(rules, ctx.world, pos) {
                        ctx.set_shape_only(pos, new_state);
                    } else {
                        ctx.set_wire_power_only_at(
                            pos,
                            base,
                            row,
                            layer,
                            new_state,
                            power_crossed,
                            !has_watcher,
                        );
                    }
                }
                ctx.world.mark_wire_settled(base);
                if crate::diagnostics::trace_updates_enabled() {
                    let order = java_hash_order_array(pos, rules.hash_origin());
                    ctx.updates.reserve(7);
                    for p in order {
                        ctx.update_neighbors_at(p);
                    }
                } else {
                    let order = java_hash_order_packed(pos, rules.hash_origin());
                    ctx.updates
                        .push(crate::behaviour::UpdateEntry::wire_neighbors(pos, order));
                }
                return;
            }
        }
        update_power_strength_concrete(&self.rules, ctx, pos, self.power_level, from);
    }

    /// Zero-allocation fast path for `TickCtx::indirect_shapes` on vanilla wire.
    #[inline]
    pub(crate) fn enqueue_indirect_shapes(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        use crate::vanilla::{INFO_WIRE, SHIFT_WIRE_SIDES};
        let rules = self.rules.as_ref();
        if !rules.has_power_info() {
            for (target, from) in self.indirect_shape_targets(ctx.world, pos) {
                crate::behaviour::trace_update("shape", target);
                ctx.enqueue_shape_one(target, from);
            }
            return;
        }
        let info = rules.info(ctx.world.get(pos));
        if info & INFO_WIRE == 0 {
            return;
        }
        let side_mask = (info >> SHIFT_WIRE_SIDES) & 0b1111;
        if side_mask == 0 {
            return;
        }
        // `Direction.Plane.HORIZONTAL` clockwise order: North (bit 0), East (bit 3),
        // South (bit 1), West (bit 2).
        const ORDER: [(Dir, u32, i32, i32); 4] = [
            (Dir::North, 1 << 0, 0, -1),
            (Dir::East, 1 << 3, 1, 0),
            (Dir::South, 1 << 1, 0, 1),
            (Dir::West, 1 << 2, -1, 0),
        ];
        if let Some(reader) = ctx.world.local_reader(pos) {
            let states = reader.states;
            let base = reader.base;
            let row = reader.row;
            let layer = reader.layer;
            let steps: [(Dir, u32, isize); 4] = [
                (Dir::North, 1 << 0, -row),
                (Dir::East, 1 << 3, 1),
                (Dir::South, 1 << 1, row),
                (Dir::West, 1 << 2, -1),
            ];
            let mut found = smallvec::SmallVec::<[(Pos, Dir); 8]>::new();
            for (dir, bit, step) in steps {
                if side_mask & bit == 0 {
                    continue;
                }
                let side_idx = base.wrapping_add_signed(step);
                if rules.info(states[side_idx]) & INFO_WIRE != 0 {
                    continue;
                }
                let side = pos.offset(dir);
                let opp = dir.opposite();
                if rules.info(states[side_idx.wrapping_add_signed(-layer)]) & INFO_WIRE != 0 {
                    found.push((side.offset(Dir::Down), opp));
                }
                if rules.info(states[side_idx.wrapping_add_signed(layer)]) & INFO_WIRE != 0 {
                    found.push((side.offset(Dir::Up), opp));
                }
            }
            for (target, from) in found {
                crate::behaviour::trace_update("shape", target);
                ctx.enqueue_shape_one(target, from);
            }
            return;
        }
        let mut found = smallvec::SmallVec::<[(Pos, Dir); 8]>::new();
        for (dir, bit, _, _) in ORDER {
            if side_mask & bit == 0 {
                continue;
            }
            let side = pos.offset(dir);
            if rules.info(ctx.world.get(side)) & INFO_WIRE != 0 {
                continue;
            }
            let opp = dir.opposite();
            let down = side.offset(Dir::Down);
            if rules.info(ctx.world.get(down)) & INFO_WIRE != 0 {
                found.push((down, opp));
            }
            let up = side.offset(Dir::Up);
            if rules.info(ctx.world.get(up)) & INFO_WIRE != 0 {
                found.push((up, opp));
            }
        }
        for (target, from) in found {
            crate::behaviour::trace_update("shape", target);
            ctx.enqueue_shape_one(target, from);
        }
    }

    /// Concrete vanilla shape-update path avoiding `WireWorld` vtable dispatch.
    #[inline]
    pub(crate) fn on_shape_update_vanilla(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if from == Dir::Down {
            pops_off(&self.rules, ctx, pos);
            return;
        }
        let rules = self.rules.as_ref();
        if !rules.has_power_info() {
            <Self as BlockBehaviour>::on_shape_update(self, ctx, pos, from);
            return;
        }
        let Some((power, current)) = rules.wire_shape(ctx.world, pos) else {
            return;
        };
        let can_connect_up =
            rules.info(ctx.world.get(pos.offset(Dir::Up))) & crate::vanilla::INFO_CONDUCTOR == 0;
        let sides = updated_shape(current, from, |dir| {
            connecting_side_vanilla(rules, ctx.world, pos, dir, can_connect_up)
        });
        if sides == current {
            return;
        }
        let Some(state) = rules.wire_with_shape(power, sides) else {
            return;
        };
        ctx.set_shape_only(pos, state);
    }
}

impl<R: WireWorld + Clone + 'static> BlockBehaviour for Wire<R> {
    /// `RedStoneWireBlock.affectNeighborsAfterRemoval`: with the wire gone,
    /// update the neighbours of each of its six neighbours — the two-step
    /// sweep that tells a torch mounted on the wire's target block that its
    /// support went dark — then re-evaluate the empty cell, and tell the dust
    /// a step up or down, which the sweep does not reach as a wire.
    fn on_removed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        for dir in crate::pos::ALL_DIRS {
            ctx.update_neighbors_at(pos.offset(dir));
        }
        if ctx.item_entities.wire_orientation.is_none() {
            let target = self
                .rules
                .block_signal(ctx, pos)
                .max(self.rules.incoming_signal(ctx.world, pos));
            if target != self.power_level {
                for p in java_hash_order_array(pos, self.rules.hash_origin()) {
                    ctx.update_neighbors_at(p);
                }
            }
        }
        update_neighbours_of_neighbouring_wires(&self.rules, ctx, pos);
    }

    /// `RedStoneWireBlock.useWithoutItem`: an empty hand turns a cross into a
    /// dot and back. Dust that has something to connect to re-derives the
    /// shape it already had, and the click does nothing.
    fn on_used(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let Some((power, old)) = self.rules.wire_shape(ctx.world, pos) else {
            return;
        };
        let connected = old.iter().filter(|s| s.connected()).count();
        let wanted = match connected {
            0 => WireSide::Side,
            4 => WireSide::None,
            _ => return,
        };
        let new = connection_state(&self.rules, ctx.world, pos, [wanted; 4]);
        if new == old {
            return;
        }
        let Some(state) = self.rules.wire_with_shape(power, new) else {
            return;
        };
        ctx.set(pos, state);
        // `updatesOnShapeChange`: a block the dust started or stopped pointing
        // at tells its own neighbours, except back toward the dust.
        for dir in [Dir::North, Dir::East, Dir::South, Dir::West] {
            let i = WIRE_SIDES.iter().position(|d| *d == dir).expect("horizontal");
            let side = pos.offset(dir);
            if old[i].connected() != new[i].connected() && self.rules.conductor(ctx.world, side) {
                ctx.update_neighbors_except(side, dir.opposite());
            }
        }
    }

    /// `RedStoneWireBlock.updateIndirectNeighbourShapes`: for every horizontal
    /// side this wire is connected on whose neighbour is *not itself wire*,
    /// shape-update the wire directly below that neighbour and the wire
    /// directly above it.
    ///
    /// That is the diagonal step of a staircase. A wire climbing a block is
    /// connected to the block, not to the wire on top of it, so nothing in the
    /// six-neighbour pass ever reaches its partner — this is the only thing
    /// that does. The 6x6 door's outer edges are built from exactly this shape
    /// and stayed dead without it.
    fn indirect_shape_targets(&self, world: &World, pos: Pos) -> Vec<(Pos, Dir)> {
        // `Direction.Plane.HORIZONTAL` is declared clockwise — NORTH, EAST,
        // SOUTH, WEST — not in `Direction.values()` order, which puts WEST
        // before EAST. A loop written against the wrong one emits the same set
        // of updates in a different sequence, and redstone is order-sensitive.
        const HORIZONTAL: [Dir; 4] = [Dir::North, Dir::East, Dir::South, Dir::West];
        let Some((_, sides)) = self.rules.wire_shape(world, pos) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for dir in HORIZONTAL {
            let Some(index) = side_index(dir) else {
                continue;
            };
            if sides[index] == WireSide::None {
                continue;
            }
            let side = pos.offset(dir);
            if self.rules.wire_power(world, side).is_some() {
                continue;
            }
            for step in [Dir::Down, Dir::Up] {
                let partner = side.offset(step);
                if self.rules.wire_power(world, partner).is_some() {
                    out.push((partner, dir.opposite()));
                }
            }
        }
        out
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if from == Dir::Down && pops_off(&self.rules, ctx, pos) {
            return;
        }
        update_power_strength_concrete(&self.rules, ctx, pos, self.power_level, from);
    }

    /// `RedStoneWireBlock.onPlace` runs `updatePowerStrength` too, so dust
    /// recomputes itself the moment it is written into the world.
    ///
    /// That is what corrects the authored power level of a schematic: a build
    /// saved with dust at 1 is placed, each wire re-evaluates, and the ones
    /// with nothing feeding them drop to 0 — even under `knownShape`, where no
    /// update passes run at all. Without this the engine kept the file's
    /// values and started three cells hot.
    /// The rest of `onPlace` matters just as much, and is *unconditional*:
    /// whatever the recomputed power, dust always pokes the neighbours of the
    /// blocks above and below it, plus any neighbouring wires. That reaches two
    /// blocks out — a wire sitting on a barrel notifies the comparator on the
    /// barrel's far side — and it is the only thing that wakes diodes during a
    /// `knownShape` placement, where no update pass runs.
    fn on_placed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        update_power_strength_concrete(&self.rules, ctx, pos, self.power_level, Dir::Up);
        for dir in [Dir::Down, Dir::Up] {
            ctx.update_neighbors_at(pos.offset(dir));
        }
        update_neighbours_of_neighbouring_wires(&self.rules, ctx, pos);
    }

    /// `RedStoneWireBlock.updateShape`.
    ///
    /// From above, the whole connection state is recomputed. From a horizontal
    /// neighbour, vanilla takes a shortcut: if that face's *connectedness* is
    /// unchanged and the wire is not a cross, only that face is rewritten —
    /// which preserves an `up` that a full recompute would flatten. Anything
    /// else recomputes from scratch, keeping only the power level.
    ///
    /// From below, all that matters is whether the dust still has a floor.
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if from == Dir::Down {
            pops_off(&self.rules, ctx, pos);
            return;
        }
        let Some((power, current)) = self.rules.wire_shape(ctx.world, pos) else {
            return;
        };
        let sides = if from == Dir::Up {
            connection_state(&self.rules, ctx.world, pos, current)
        } else {
            let Some(index) = side_index(from) else {
                return;
            };
            let is_cross = current.iter().all(|s| s.connected());
            let can_connect_up = !self.rules.conductor(ctx.world, pos.offset(Dir::Up));
            let side = connecting_side(&self.rules, ctx.world, pos, from, can_connect_up);
            if side.connected() == current[index].connected() && !is_cross {
                let mut sides = current;
                sides[index] = side;
                sides
            } else {
                connection_state(&self.rules, ctx.world, pos, current)
            }
        };
        if sides == current {
            return;
        }
        let Some(state) = self.rules.wire_with_shape(power, sides) else {
            return;
        };
        // A shape write, so it carries on through the shape pass without
        // notifying neighbours — the wire re-faces itself, and the dust beyond
        // it re-faces in turn.
        ctx.set_shape_only(pos, state);
    }

    fn name(&self) -> &'static str {
        "redstone_wire"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn climb_uses_the_stair_face_touching_the_wire() {
        use crate::{BehaviourTable, Bounds, StateRegistry};
        let mut states = StateRegistry::new();
        let wire = states.intern("minecraft:redstone_wire[power=0]").unwrap();
        let mut fixtures = Vec::new();
        for dir in WIRE_SIDES {
            for facing in WIRE_SIDES {
                let stair = states
                    .intern(&format!(
                        "minecraft:oak_stairs[facing={},half=top,shape=straight,waterlogged=false]",
                        facing.name()
                    ))
                    .unwrap();
                fixtures.push((dir, facing, stair));
            }
        }
        let rules = crate::vanilla::register_all(&mut states, &mut BehaviourTable::new());
        let pos = Pos::new(0, 0, 0);
        for (dir, facing, stair) in fixtures {
            let mut world = World::new(Bounds::new(Pos::new(-1, -1, -1), Pos::new(1, 1, 1)));
            let side = pos.offset(dir);
            world.set(pos, wire);
            world.set(side, stair);
            world.set(side.offset(Dir::Up), wire);
            let expected = if facing == dir.opposite() { WireSide::Up } else { WireSide::Side };
            assert_eq!(connecting_side(&rules, &world, pos, dir, true), expected);
            assert_eq!(connecting_side_vanilla(&rules, &world, pos, dir, true), expected);
        }
    }

    #[test]
    fn the_hash_order_matches_javas_buckets() {
        // Hand-checked against Java: HashSet of (0,0,0) and neighbours.
        let order = java_hash_order(Pos::new(0, 0, 0), Pos::new(0, 0, 0));
        assert_eq!(order.len(), 7);
        // Every position appears exactly once.
        let mut seen = std::collections::HashSet::new();
        for p in &order {
            assert!(seen.insert(*p));
        }
        // Exhaustive 0-1 principle check of sort7_u8 across all 128 binary inputs.
        for mask in 0u8..128 {
            let mut a = std::array::from_fn(|i| (((mask >> i) & 1) << 3) | (i as u8));
            let mut expected = a;
            expected.sort();
            sort7_u8(&mut a);
            assert_eq!(a, expected, "sort7_u8 failed on mask {mask:07b}");
        }
    }
}

#[cfg(test)]
mod directional_tests {
    use super::*;
    use crate::pos::Bounds;

    struct RawSides([WireSide; 4]);

    impl RawSides {
        fn at(&self, pos: Pos) -> WireSide {
            WIRE_SIDES.into_iter().position(|dir| {
                let (x, _, z) = dir.delta();
                pos.x == x && pos.z == z
            }).map_or(WireSide::None, |index| self.0[index])
        }
    }

    // Materialize every possible raw result through the original public shape
    // calculation, so the oracle includes its dot and axis-symmetry behavior.
    impl WireWorld for RawSides {
        fn block_signal(&self, _: &TickCtx<'_>, _: Pos) -> u8 { 0 }
        fn conductor(&self, _: &World, pos: Pos) -> bool {
            pos.y == 0 && self.at(pos) == WireSide::None
        }
        fn wire_power(&self, _: &World, _: Pos) -> Option<u8> { None }
        fn wire_with_power(&self, _: &World, _: Pos, _: u8) -> Option<StateId> { None }
        fn wire_shape(&self, _: &World, _: Pos) -> Option<(u8, [WireSide; 4])> { None }
        fn wire_with_shape(&self, _: u8, _: [WireSide; 4]) -> Option<StateId> { None }
        fn should_connect_to(&self, _: &World, pos: Pos, from: Option<Dir>) -> bool {
            (pos.y == 1 && from.is_none() && self.at(pos) == WireSide::Up)
                || (pos.y == 0 && from.is_some() && self.at(pos) == WireSide::Side)
        }
        fn sturdy_up(&self, _: &World, pos: Pos) -> bool {
            pos.y == 0 && self.at(pos) == WireSide::Up
        }
        fn full_block(&self, _: &World, pos: Pos) -> bool {
            pos.y == 0 && self.at(pos) == WireSide::Up
        }
    }

    fn sides(mut value: usize) -> [WireSide; 4] {
        std::array::from_fn(|_| {
            let side = [WireSide::None, WireSide::Side, WireSide::Up][value % 3];
            value /= 3;
            side
        })
    }

    #[test]
    fn directional_answer_matches_all_raw_and_stored_shapes() {
        let pos = Pos::new(0, 0, 0);
        let world = World::new(Bounds::new(Pos::new(-2, -2, -2), Pos::new(2, 2, 2)));
        for raw in 0..81 {
            let rules = RawSides(sides(raw));
            for stored in 0..81 {
                let current = sides(stored);
                let expected = connection_state(&rules, &world, pos, current);
                for (index, toward) in WIRE_SIDES.into_iter().enumerate() {
                    let actual = connected_toward_by(current, toward, |dir| {
                        connecting_side(&rules, &world, pos, dir, true)
                    });
                    assert_eq!(actual, expected[index].connected(),
                        "raw={raw} stored={stored} toward={toward:?}");
                }
            }
        }
    }

    #[test]
    fn already_connected_direction_does_not_query_other_sides() {
        let mut calls = Vec::new();
        assert!(connected_toward_by([WireSide::None; 4], Dir::North, |dir| {
            calls.push(dir);
            WireSide::Up
        }));
        assert_eq!(calls, [Dir::North]);
    }
}

#[cfg(test)]
mod hash_order_ground_truth {
    use super::*;
    use crate::pos::Pos;

    /// Printed by real Java against the 26.2 jar:
    /// `HashSet<BlockPos>` seeded with a position and its six neighbours,
    /// iterated. This is the set `updatePowerStrength` walks to decide which
    /// positions hear a wire's power change, and its order is observable.
    #[test]
    fn the_hash_order_matches_real_java() {
        #[allow(clippy::type_complexity)]
        let cases: &[(Pos, &[(i32, i32, i32)])] = &[
            (
                Pos::new(2, 2, 3),
                &[
                    (2, 3, 3),
                    (2, 2, 2),
                    (1, 2, 3),
                    (2, 2, 3),
                    (2, 1, 3),
                    (2, 2, 4),
                    (3, 2, 3),
                ],
            ),
            (
                Pos::new(1, 10, 4),
                &[
                    (1, 11, 4),
                    (1, 10, 3),
                    (0, 10, 4),
                    (1, 10, 4),
                    (1, 9, 4),
                    (1, 10, 5),
                    (2, 10, 4),
                ],
            ),
            (
                Pos::new(2, 2, 2),
                &[
                    (2, 3, 2),
                    (2, 2, 1),
                    (1, 2, 2),
                    (2, 2, 2),
                    (2, 1, 2),
                    (2, 2, 3),
                    (3, 2, 2),
                ],
            ),
            (
                Pos::new(3, 2, 2),
                &[
                    (3, 3, 2),
                    (3, 2, 1),
                    (2, 2, 2),
                    (3, 2, 2),
                    (3, 1, 2),
                    (3, 2, 3),
                    (4, 2, 2),
                ],
            ),
            (
                Pos::new(4, 7, 2),
                &[
                    (4, 6, 2),
                    (4, 7, 3),
                    (5, 7, 2),
                    (4, 8, 2),
                    (4, 7, 1),
                    (3, 7, 2),
                    (4, 7, 2),
                ],
            ),
            (
                Pos::new(11, 7, 4),
                &[
                    (11, 8, 4),
                    (11, 7, 3),
                    (10, 7, 4),
                    (11, 7, 4),
                    (11, 6, 4),
                    (11, 7, 5),
                    (12, 7, 4),
                ],
            ),
            (
                Pos::new(2, 5, 3),
                &[
                    (2, 5, 3),
                    (2, 4, 3),
                    (2, 5, 4),
                    (3, 5, 3),
                    (2, 6, 3),
                    (2, 5, 2),
                    (1, 5, 3),
                ],
            ),
            (
                Pos::new(13, 5, 3),
                &[
                    (13, 6, 3),
                    (13, 5, 2),
                    (12, 5, 3),
                    (13, 5, 3),
                    (13, 4, 3),
                    (13, 5, 4),
                    (14, 5, 3),
                ],
            ),
            (
                Pos::new(0, 0, 0),
                &[
                    (0, 0, 0),
                    (0, 0, -1),
                    (-1, 0, 0),
                    (0, 0, 1),
                    (1, 0, 0),
                    (0, -1, 0),
                    (0, 1, 0),
                ],
            ),
            (
                Pos::new(7, 5, 1),
                &[
                    (7, 6, 1),
                    (7, 5, 0),
                    (6, 5, 1),
                    (7, 5, 1),
                    (7, 4, 1),
                    (7, 5, 2),
                    (8, 5, 1),
                ],
            ),
        ];
        for (pos, want) in cases {
            let got: Vec<(i32, i32, i32)> = java_hash_order(*pos, Pos::new(0, 0, 0))
                .iter()
                .map(|p| (p.x, p.y, p.z))
                .collect();
            let want: Vec<(i32, i32, i32)> = want.to_vec();
            assert_eq!(got, want, "hash order for {pos:?}");
        }
    }
}

#[cfg(test)]
mod hash_origin_matters {
    use super::*;
    use crate::pos::Pos;

    /// The same block, hashed where it stands and hashed at the origin, hands
    /// `updateNeighborsAt` its seven positions in different orders.
    ///
    /// Both sides are real Java run against the 26.2 jar. The dust cascade's
    /// cell at local (5,2,1) sits at world y=102 in the capture, and that one
    /// difference is the whole reason its six pistons fire 5,3,2,1,4,6 rather
    /// than sweeping 5,4,3,2,1,6 — and, a hundred blocks away in a saved world,
    /// the reason the vault door's tick-80 piston race went the other way.
    #[test]
    fn the_world_origin_changes_the_hash_order() {
        let cell = Pos::new(5, 2, 1);
        let at_origin: Vec<(i32, i32, i32)> = java_hash_order(cell, Pos::new(0, 0, 0))
            .iter()
            .map(|p| (p.x, p.y, p.z))
            .collect();
        let in_world: Vec<(i32, i32, i32)> = java_hash_order(cell, Pos::new(0, 100, 0))
            .iter()
            .map(|p| (p.x, p.y, p.z))
            .collect();

        assert_eq!(
            at_origin,
            vec![
                (5, 3, 1),
                (5, 2, 0),
                (4, 2, 1),
                (5, 2, 1),
                (5, 1, 1),
                (5, 2, 2),
                (6, 2, 1)
            ],
        );
        assert_eq!(
            in_world,
            vec![
                (5, 2, 1),
                (5, 1, 1),
                (5, 2, 2),
                (6, 2, 1),
                (5, 3, 1),
                (5, 2, 0),
                (4, 2, 1)
            ],
        );
        assert_ne!(at_origin, in_world, "the offset must not be a no-op");
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::*;
fn bucket_reference(pos: Pos, origin: Pos) -> Vec<Pos> {
    let mut entries: Vec<Pos> = vec![pos];
    for dir in crate::pos::JAVA_DIRECTIONS {
        entries.push(pos.offset(dir));
    }
    let mut buckets: Vec<Vec<Pos>> = vec![Vec::new(); 16];
    for p in entries {
        // `BlockPos.hashCode` runs on the position the game holds, which is a
        // *world* position. This engine's world is zero-based, so the two agree
        // only when the build happens to sit at the origin. They differ by a
        // constant offset, and a constant offset does not preserve the bucket:
        // a dust cell at local y=2 and world y=102 hands `updateNeighborsAt`
        // its seven positions in genuinely different orders.
        let (x, y, z) = (
            p.x.wrapping_add(origin.x),
            p.y.wrapping_add(origin.y),
            p.z.wrapping_add(origin.z),
        );
        let hash = y
            .wrapping_add(z.wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(x);
        let spread = hash ^ (((hash as u32) >> 16) as i32);
        buckets[(spread & 15) as usize].push(p);
    }
    buckets.into_iter().flatten().collect()
}

    #[test]
    fn array_matches_java_bucket_reference() {
        let origins = [Pos::new(0,0,0), Pos::new(0,100,0), Pos::new(-31,-19,63),
            Pos::new(i32::MAX,i32::MIN,i32::MAX), Pos::new(i32::MIN,i32::MAX,i32::MIN)];
        for x in -10..10 { for y in -3..4 { for z in -2..3 {
            let p = Pos::new(x,y,z);
            for origin in origins { assert_eq!(java_hash_order_array(p, origin).as_slice(), bucket_reference(p,origin)); }
        } } }
    }

    #[test]
    fn packed_fast_path_matches_slow_across_all_low16_and_hi_nibbles() {
        for hi in 0..16i32 {
            let base = hi << 16;
            for x in [0, 1, 960, 961, 962, 1000, 12345, 32767, 64573, 64574, 64575, 65535] {
                let p = Pos::new(base.wrapping_add(x), 0, 0);
                assert_eq!(java_hash_order_array(p, Pos::new(0, 0, 0)).as_slice(), bucket_reference(p, Pos::new(0, 0, 0)));
            }
        }
        // Exhaustively sweep all 65,536 low-16 bit patterns for hi = 5.
        for lo in 0..=65535i32 {
            let p = Pos::new((5 << 16) + lo, 0, 0);
            let h0 = p.x;
            assert_eq!(java_hash_order_packed(p, Pos::new(0, 0, 0)), java_hash_order_packed_slow(h0));
        }
    }
}
