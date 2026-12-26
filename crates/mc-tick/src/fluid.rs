//! Water, from `FlowingFluid` + `WaterFluid` bytecode.
//!
//! # The vanilla model
//!
//! A water cell is a `FluidState`: source (amount 8), flowing (amount 1-7) or
//! falling (amount 8 with `FALLING`). The block state carries the legacy
//! `level` property: source 0, flowing `8 - amount`, falling 8. Every 5 game
//! ticks (`WaterFluid.getTickDelay`) a scheduled **fluid** tick — a separate
//! queue from block ticks, drained in its own phase — runs:
//!
//! - A non-source recomputes itself (`getNewLiquid`): the strongest same-fluid
//!   horizontal neighbour minus the drop-off of 1; **falling 8** whenever any
//!   water sits directly above; a full **source** when two or more horizontal
//!   sources flank it and the block below is solid or source water (infinite
//!   water). Zero or less means the block empties to air.
//! - Then it spreads (`spread`): **down first** — anything that can hold fluid
//!   below receives falling water and side spread is skipped (unless three or
//!   more neighbouring sources feed this cell); otherwise sideways, but only
//!   if this is a source or the cell below is not already a hole being fed.
//! - Side spread (`spreadToSides`) does the slope search: each passable
//!   horizontal direction is scored by its distance to the nearest hole within
//!   `getSlopeFindDistance` = 4, and only minimum-distance directions receive
//!   water — which is why a stream on a table runs straight for the edge.
//!
//! Writes are **loud** (vanilla flag 3), and every placed fluid schedules its
//! own next tick (`LiquidBlock.onPlace`).
//!
//! # Approximations, documented
//!
//! `canPassThroughWall` is a shape computation over collision faces; this
//! engine approximates it with the full-cube table — water flows between any
//! two non-full-cube cells. Waterlogged blocks count as *sources for
//! neighbours* (their `getFluidState` is a full source). Scaffolding runs its
//! scheduled source spread; other waterlogged blocks do not run their own
//! spread tick here; a build that relies on water leaking out of a
//! waterlogged stair will diverge and the capture that shows it becomes the
//! fixture for doing walls properly.

use crate::behaviour::{BlockBehaviour, TickCtx};
use crate::pos::{Dir, Pos};
use crate::state::StateId;
use crate::world::World;

/// `WaterFluid.getTickDelay`.
pub const WATER_TICK_DELAY: u64 = 5;
/// `LavaFluid.getTickDelay` in the Overworld.
pub const LAVA_TICK_DELAY: u64 = 30;
/// `BubbleColumnBlock.CHECK_PERIOD`.
pub const BUBBLE_COLUMN_CHECK_PERIOD: u64 = 5;
/// `LiquidBlock.BUBBLE_COLUMN_CHECK_DELAY`.
pub const BUBBLE_COLUMN_SOURCE_DELAY: u64 = 20;
/// `WaterFluid.getDropOff`.
pub const WATER_DROP_OFF: u8 = 1;
/// `LavaFluid.getDropOff` in the Overworld.
pub const LAVA_DROP_OFF: u8 = 2;
/// `WaterFluid.getSlopeFindDistance`.
pub const SLOPE_FIND_DISTANCE: u8 = 4;
/// `LavaFluid.getSlopeFindDistance` in the Overworld.
pub const LAVA_SLOPE_FIND_DISTANCE: u8 = 2;

/// Packed 1-byte fluid metadata flags indexed by `StateId::raw()`.
/// Low nibble (`0x0F`): `0`=none, `1..=7`=Flowing(1..=7), `8`=Source, `9`=Falling.
pub(crate) const FLUID_CODE_MASK: u8 = 0x0F;
pub(crate) const FLUID_CODE_SOURCE: u8 = 8;
pub(crate) const FLUID_CODE_FALLING: u8 = 9;
pub(crate) const FLUID_SOLID: u8 = 1 << 4;
pub(crate) const FLUID_FLOOR: u8 = 1 << 5;
pub(crate) const FLUID_WATERLOGGABLE: u8 = 1 << 6;
/// Air, or a block water washes away.
pub(crate) const FLUID_OPEN: u8 = 1 << 7;

// `Direction.Plane.HORIZONTAL` order — clockwise, not `values()` order.
const HORIZONTALS: [Dir; 4] = [Dir::North, Dir::East, Dir::South, Dir::West];

/// One cell's worth of water, `FluidState` distilled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaterKind {
    /// A still source, amount 8.
    Source,
    /// Flowing, amount 1-7 (higher is fuller).
    Flowing(u8),
    /// Falling, amount 8 with the `FALLING` flag.
    Falling,
}

impl WaterKind {
    /// `FluidState.getAmount`.
    pub fn amount(self) -> u8 {
        match self {
            WaterKind::Source | WaterKind::Falling => 8,
            WaterKind::Flowing(amount) => amount,
        }
    }

    /// `FluidState.getOwnHeight` = amount / 9.
    pub fn own_height(self) -> f32 {
        f32::from(self.amount()) / 9.0
    }

    /// Whether this is a source.
    pub fn is_source(self) -> bool {
        matches!(self, WaterKind::Source)
    }

    /// The block-state `level` property: source 0, flowing `8 - amount`,
    /// falling 8 (`FlowingFluid.getLegacyLevel`).
    pub fn legacy_level(self) -> u8 {
        match self {
            WaterKind::Source => 0,
            WaterKind::Flowing(amount) => 8 - amount,
            WaterKind::Falling => 8,
        }
    }

    /// From the block-state `level` property.
    pub fn from_level(level: u8) -> WaterKind {
        match level {
            0 => WaterKind::Source,
            1..=7 => WaterKind::Flowing(8 - level),
            _ => WaterKind::Falling,
        }
    }
}

/// What the water tick needs to know about everything that is not water.
pub trait FluidWorld: Send + Sync {
    /// The water at `pos`, if any — plain water blocks, waterlogged blocks and
    /// bubble columns all answer (vanilla `getFluidState`).
    fn water(&self, world: &World, pos: Pos) -> Option<WaterKind>;
    /// Whether flow can enter `pos` by replacing what is there: air, or a block
    /// it washes away.
    fn can_flow_into(&self, world: &World, pos: Pos) -> bool;
    /// Whether `pos` is a full collision cube (`blocksMotion` / sturdy faces).
    fn is_solid(&self, world: &World, pos: Pos) -> bool;
    /// Vanilla `BlockStateBase.isSolid()` floor predicate for infinite-water
    /// source conversion (`FlowingFluid.getNewLiquid`). Defaults to `is_solid`.
    fn is_fluid_floor(&self, world: &World, pos: Pos) -> bool {
        self.is_solid(world, pos)
    }
    /// If `pos` holds a dry `SimpleWaterloggedBlock` (`waterlogged=false`),
    /// returns its `waterlogged=true` counterpart (`SimpleWaterloggedBlock.placeLiquid`
    /// accepts still `Fluids.WATER` sources).
    fn waterlogged_counterpart(&self, _world: &World, _pos: Pos) -> Option<StateId> {
        None
    }
    /// The `minecraft:water` state with the given legacy `level`.
    fn water_state(&self, level: u8) -> Option<StateId>;

    /// Fast state-level water check avoiding redundant `world.get(pos)` lookups.
    #[inline]
    fn water_of_state(&self, world: &World, pos: Pos, _state: StateId) -> Option<WaterKind> {
        self.water(world, pos)
    }

    /// Fast state-level full-cube solidity check.
    #[inline]
    fn is_solid_state(&self, world: &World, pos: Pos, _state: StateId) -> bool {
        self.is_solid(world, pos)
    }

    /// Fast state-level replaceable flow check.
    #[inline]
    fn can_flow_into_state(&self, world: &World, pos: Pos, _state: StateId) -> bool {
        self.can_flow_into(world, pos)
    }

    /// Optional packed 1-byte fluid metadata table indexed by `StateId::raw()`
    /// for zero-bounds-check interior fluid spread and BFS slope search.
    #[inline]
    fn fluid_info_table(&self) -> Option<&[u8]> {
        None
    }

    /// Pre-interned `minecraft:bubble_column[drag=drag]` state, if any.
    #[inline]
    fn bubble_state(&self, _drag: bool) -> Option<StateId> {
        None
    }

    /// Returns `Some(false)` for `soul_sand`, `Some(true)` for `magma_block`.
    #[inline]
    fn bubble_source_drag(&self, _state: StateId) -> Option<bool> {
        None
    }

    /// Returns `Some(drag)` if `state` is `minecraft:bubble_column`.
    #[inline]
    fn bubble_column_drag(&self, _state: StateId) -> Option<bool> {
        None
    }

    /// Returns `true` iff `state` is plain `minecraft:water[level=0]`.
    #[inline]
    fn is_plain_water_source(&self, _state: StateId) -> bool {
        false
    }

    /// `FlowingFluid.canPassThroughWall`: whether fluid can flow across the
    /// shared face between `from` and `to` in direction `dir`.
    #[inline]
    fn can_pass_wall(&self, _world: &World, _from: Pos, _to: Pos, _dir: Dir) -> bool {
        true
    }

    /// Whether any registered state has partial (non-full-cube) blocked faces
    /// such as slabs, stairs, or trapdoors.
    #[inline]
    fn has_partial_fluid_walls(&self) -> bool {
        false
    }

    /// The lava at `pos`, if any (`minecraft:lava`).
    #[inline]
    fn lava(&self, _world: &World, _pos: Pos) -> Option<WaterKind> {
        None
    }

    /// The `minecraft:lava` state with the given legacy `level`.
    #[inline]
    fn lava_state(&self, _level: u8) -> Option<StateId> {
        None
    }

    /// Pre-interned `minecraft:cobblestone` state for flowing lava + water.
    #[inline]
    fn cobblestone_state(&self) -> Option<StateId> {
        None
    }

    /// Pre-interned `minecraft:obsidian` state for source lava + water.
    #[inline]
    fn obsidian_state(&self) -> Option<StateId> {
        None
    }

    /// Pre-interned `minecraft:stone` state for falling lava onto water.
    #[inline]
    fn stone_state(&self) -> Option<StateId> {
        None
    }

    /// Pre-interned `minecraft:basalt` state for lava on soul soil + blue ice.
    #[inline]
    fn basalt_state(&self) -> Option<StateId> {
        None
    }

    /// Returns `true` iff `state` is `minecraft:soul_soil`.
    #[inline]
    fn is_soul_soil(&self, _state: StateId) -> bool {
        false
    }

    /// Returns `true` iff `state` is `minecraft:blue_ice`.
    #[inline]
    fn is_blue_ice(&self, _state: StateId) -> bool {
        false
    }

    /// Returns `true` iff `state` is plain `minecraft:water` (any level).
    #[inline]
    fn is_plain_water(&self, _state: StateId) -> bool {
        false
    }
}

/// Whether flow can pass from `from` into `pos` in direction `dir`: not blocked
/// by a wall face, not solid, not a source, and either already flowing water or
/// replaceable — vanilla's `canPassThrough`.
#[inline]
fn can_pass_through<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    from: Pos,
    pos: Pos,
    dir: Dir,
) -> bool {
    if !rules.can_pass_wall(world, from, pos, dir) {
        return false;
    }
    let state = world.get(pos);
    if state == StateId::AIR {
        return true;
    }
    if rules.is_solid_state(world, pos, state) {
        return false;
    }
    match rules.water_of_state(world, pos, state) {
        Some(kind) => !kind.is_source(),
        None => rules.can_flow_into_state(world, pos, state),
    }
}

/// `isWaterHole`: the cell below a candidate can swallow flow — same fluid or
/// a cell water could enter, with no solid face blocking downward passage.
#[inline]
fn is_hole<R: FluidWorld + ?Sized>(rules: &R, world: &World, from: Pos, below: Pos) -> bool {
    if !rules.can_pass_wall(world, from, below, Dir::Down) {
        return false;
    }
    let state = world.get(below);
    if state == StateId::AIR {
        return true;
    }
    if rules.is_solid_state(world, below, state) {
        return false;
    }
    rules.water_of_state(world, below, state).is_some()
        || rules.can_flow_into_state(world, below, state)
}

/// How many of the four horizontal neighbours are sources (`sourceNeighborCount`).
#[inline]
fn source_neighbour_count<R: FluidWorld + ?Sized>(rules: &R, world: &World, pos: Pos) -> usize {
    HORIZONTALS
        .iter()
        .filter(|dir| {
            let n = pos.offset(**dir);
            rules.can_pass_wall(world, pos, n, **dir)
                && rules.water(world, n).is_some_and(WaterKind::is_source)
        })
        .count()
}

/// `getNewLiquid`: what the cell at `pos` should contain, judged from its
/// neighbours. `None` means empty.
#[inline]
pub fn new_liquid<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    pos: Pos,
) -> Option<WaterKind> {
    let mut strongest = 0u8;
    let mut sources = 0usize;
    for dir in HORIZONTALS {
        let n = pos.offset(dir);
        if !rules.can_pass_wall(world, pos, n, dir) {
            continue;
        }
        if let Some(kind) = rules.water(world, n) {
            if kind.is_source() {
                sources += 1;
            }
            strongest = strongest.max(kind.amount());
        }
    }
    // Infinite water: two flanking sources over a solid or source floor.
    if sources >= 2 {
        let below = pos.offset(Dir::Down);
        if rules.is_fluid_floor(world, below)
            || rules.water(world, below).is_some_and(WaterKind::is_source)
        {
            return Some(WaterKind::Source);
        }
    }
    // Any water directly above (when not blocked by a face) makes this cell falling.
    let above = pos.offset(Dir::Up);
    if rules.can_pass_wall(world, pos, above, Dir::Up) && rules.water(world, above).is_some() {
        return Some(WaterKind::Falling);
    }
    let amount = strongest.saturating_sub(WATER_DROP_OFF);
    (amount > 0).then_some(WaterKind::Flowing(amount))
}

/// Write water into `pos` and schedule its own tick — `spreadTo` plus the
/// `LiquidBlock.onPlace` schedule that a real placement gets.
#[inline]
fn spread_to<R: FluidWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    kind: WaterKind,
) {
    if kind.is_source() {
        if let Some(wet) = rules.waterlogged_counterpart(ctx.world, pos) {
            ctx.set(pos, wet);
            schedule_fluid(ctx, pos);
            return;
        }
    }
    let Some(state) = rules.water_state(kind.legacy_level()) else {
        return;
    };
    let washed = ctx.world.get(pos);
    if washed != StateId::AIR && rules.water_of_state(ctx.world, pos, washed).is_none() {
        // `WaterFluid.beforeDestroyingBlock`: it drops what a hand would get.
        let descriptor = ctx.states.descriptor(washed).unwrap_or_default();
        if let Some(item) = crate::vanilla::washed_item(crate::state::block_name(descriptor)) {
            ctx.pop_item(pos, &item);
        }
    }
    ctx.set(pos, state);
    schedule_fluid(ctx, pos);
}

/// Schedule a water tick. The queue dedupes per position on its own, exactly as
/// the game's fluid ticks do.
#[inline]
pub fn schedule_fluid(ctx: &mut TickCtx<'_>, pos: Pos) {
    ctx.schedule_fluid(pos, WATER_TICK_DELAY);
}

/// `getSlopeDistance`: nearest hole within `max_depth` (`<= SLOPE_FIND_DISTANCE`),
/// walking passable cells and never doubling back, with exact alpha-beta depth
/// pruning whenever a shallower hole is found.
fn slope_distance<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    pos: Pos,
    depth: u8,
    excluding: Dir,
    max_depth: u8,
) -> u16 {
    let mut best = 1000u16;
    let mut limit = max_depth;
    for dir in HORIZONTALS {
        if dir == excluding {
            continue;
        }
        let target = pos.offset(dir);
        if !can_pass_through(rules, world, pos, target, dir) {
            continue;
        }
        if is_hole(rules, world, target, target.offset(Dir::Down)) {
            return u16::from(depth);
        }
        if depth < limit {
            let sub = slope_distance(rules, world, target, depth + 1, dir.opposite(), limit);
            if sub < best {
                best = sub;
                // A branch found a hole at `best`; sibling branches only matter
                // if they beat `best`, so cap their recursion depth strictly below it.
                if best <= u16::from(depth) {
                    return best;
                }
                limit = limit.min((best - 1) as u8);
            }
        }
    }
    best
}

/// `getNewLiquid` using flat-slice indexing and packed 1-byte `fluid_info`.
#[inline]
fn new_liquid_fast(
    states: &[StateId],
    finfo: &[u8],
    idx: usize,
    sx: isize,
    layer: isize,
) -> Option<WaterKind> {
    let f_at = |i: usize| -> u8 {
        let raw = states[i].raw() as usize;
        finfo.get(raw).copied().unwrap_or(0)
    };
    let mut strongest = 0u8;
    let mut sources = 0u32;
    for step in [-sx, 1isize, sx, -1isize] {
        let code = f_at(idx.wrapping_add_signed(step)) & FLUID_CODE_MASK;
        if code != 0 {
            if code == FLUID_CODE_SOURCE {
                sources += 1;
                strongest = 8;
            } else if code == FLUID_CODE_FALLING {
                strongest = 8;
            } else if code > strongest {
                strongest = code;
            }
        }
    }
    if sources >= 2 {
        let bf = f_at(idx.wrapping_add_signed(-layer));
        if (bf & FLUID_FLOOR != 0) || (bf & FLUID_CODE_MASK == FLUID_CODE_SOURCE) {
            return Some(WaterKind::Source);
        }
    }
    if f_at(idx.wrapping_add_signed(layer)) & FLUID_CODE_MASK != 0 {
        return Some(WaterKind::Falling);
    }
    let amount = strongest.saturating_sub(WATER_DROP_OFF);
    (amount > 0).then_some(WaterKind::Flowing(amount))
}

/// `getSpread` fast path for interior cells (`>= 5` blocks from horizontal world
/// borders and `>= 1` vertically): uses direct flat-slice indexing, packed 1-byte
/// `fluid_info`, immediate distance-0 / single-candidate shortcuts (skipping BFS
/// completely), and lockstep depth-by-depth BFS sharing an 11x11 memo cache.
fn spread_directions_fast(
    states: &[StateId],
    finfo: &[u8],
    base: usize,
    sx: isize,
    layer: isize,
) -> smallvec::SmallVec<[(Dir, WaterKind); 4]> {
    let f_at = |i: usize| -> u8 {
        let raw = states[i].raw() as usize;
        finfo.get(raw).copied().unwrap_or(0)
    };
    const DIR_DELTAS: [(Dir, i8, i8); 4] = [
        (Dir::North, 0, -1),
        (Dir::East, 1, 0),
        (Dir::South, 0, 1),
        (Dir::West, -1, 0),
    ];
    let steps = [-sx, 1isize, sx, -1isize];
    let slot_steps: [i8; 4] = [-11, 1, 11, -1];

    // Pass 1: inspect all 4 immediate neighbours before doing any BFS or
    // touching the 121-byte slope cache.
    // Record (dir, start_slot, t_idx, can_replace, can_waterlog, is_hole).
    let mut holes: smallvec::SmallVec<[(Dir, WaterKind); 4]> = smallvec::SmallVec::new();
    let mut non_holes: [(Dir, u8, usize, bool, bool); 4] = [(Dir::North, 0, 0, false, false); 4];
    let mut non_hole_len = 0usize;

    for (di, &(dir, dx0, dz0)) in DIR_DELTAS.iter().enumerate() {
        let t_idx = base.wrapping_add_signed(steps[di]);
        let tf = f_at(t_idx);
        if tf & FLUID_SOLID != 0 {
            continue;
        }
        let t_code = tf & FLUID_CODE_MASK;
        if t_code == FLUID_CODE_SOURCE {
            continue;
        }
        let can_replace = (tf & FLUID_OPEN != 0) || t_code != 0;
        let can_waterlog = !can_replace && (tf & FLUID_WATERLOGGABLE != 0);
        if !can_replace && !can_waterlog {
            continue;
        }
        let bf = f_at(t_idx.wrapping_add_signed(-layer));
        let target_is_hole =
            (bf & FLUID_SOLID == 0) && ((bf & FLUID_OPEN != 0) || (bf & FLUID_CODE_MASK != 0));
        if target_is_hole {
            let Some(landing) = new_liquid_fast(states, finfo, t_idx, sx, layer) else {
                continue;
            };
            if !can_replace && (!can_waterlog || !landing.is_source()) {
                continue;
            }
            holes.push((dir, landing));
        } else if holes.is_empty() {
            let start_slot = ((dz0 + 5) * 11 + (dx0 + 5)) as u8;
            non_holes[non_hole_len] = (dir, start_slot, t_idx, can_replace, can_waterlog);
            non_hole_len += 1;
        }
    }
    // Distance-0 hole found: no non-hole direction can tie or beat distance 0.
    if !holes.is_empty() {
        return holes;
    }
    if non_hole_len == 0 {
        return holes;
    }

    // Filter non-hole candidates through `new_liquid_fast` and waterlog check.
    let mut cands: [(Dir, WaterKind, u8, usize, bool); 4] =
        [(Dir::North, WaterKind::Source, 0, 0, false); 4];
    let mut cand_len = 0usize;
    for &(dir, start_slot, t_idx, can_replace, can_waterlog) in &non_holes[..non_hole_len] {
        let Some(landing) = new_liquid_fast(states, finfo, t_idx, sx, layer) else {
            continue;
        };
        if !can_replace && (!can_waterlog || !landing.is_source()) {
            continue;
        }
        cands[cand_len] = (dir, landing, start_slot, t_idx, can_replace);
        cand_len += 1;
    }
    if cand_len == 0 {
        return holes;
    }
    // Exact mathematical identity: with a single valid direction, any distance
    // (1..=4 or 1000) satisfies `distance <= 1000`, so BFS cannot change the result.
    if cand_len == 1 {
        holes.push((cands[0].0, cands[0].1));
        return holes;
    }

    // 11x11 shared passability/hole cache centered at (5, 5) = slot 60.
    // 0 = unknown, 1 = blocked, 2 = passable (no hole), 3 = passable (hole below).
    let mut cache = [0u8; 121];
    // Compact lockstep depth-by-depth BFS using 1-byte slots (96 bytes total vs
    // 2.5 KB with usize pairs) so the instant ANY direction hits a hole at depth `d`,
    // no direction searches past depth `d`.
    let mut visited = [0u128; 4];
    let mut qa = [[0u8; 12]; 4];
    let mut qb = [[0u8; 12]; 4];
    let mut qlen = [0u8; 4];
    for c in 0..cand_len {
        let start_slot = cands[c].2;
        if cands[c].4 {
            cache[start_slot as usize] = 2;
        }
        visited[c] = (1u128 << 60) | (1u128 << start_slot);
        qa[c][0] = start_slot;
        qlen[c] = 1;
    }

    let mut hit_mask = 0u8;
    for depth in 1..=SLOPE_FIND_DISTANCE {
        let (cur_q, next_q) = if depth & 1 == 1 {
            (&qa, &mut qb)
        } else {
            (&qb, &mut qa)
        };
        let mut next_len = [0u8; 4];
        for c in 0..cand_len {
            let mut nlen = 0usize;
            let mut vis = visited[c];
            'cand: for &cur_slot in &cur_q[c][..usize::from(qlen[c])] {
                let cdx = (cur_slot % 11) as isize - 5;
                let cdz = (cur_slot / 11) as isize - 5;
                let cur_idx = base.wrapping_add_signed(cdx + cdz * sx);
                for s in 0..4 {
                    let nslot = (cur_slot as i8 + slot_steps[s]) as u8;
                    let bit = 1u128 << nslot;
                    if vis & bit != 0 {
                        continue;
                    }
                    vis |= bit;
                    let mut cv = cache[nslot as usize];
                    if cv == 0 {
                        let nidx = cur_idx.wrapping_add_signed(steps[s]);
                        let nf = f_at(nidx);
                        let passable = (nf & FLUID_SOLID == 0)
                            && ((nf & FLUID_OPEN != 0)
                                || ((nf & FLUID_CODE_MASK) != 0
                                    && (nf & FLUID_CODE_MASK) != FLUID_CODE_SOURCE));
                        cv = if !passable {
                            1
                        } else {
                            let nbf = f_at(nidx.wrapping_add_signed(-layer));
                            let hole = (nbf & FLUID_SOLID == 0)
                                && ((nbf & FLUID_OPEN != 0) || (nbf & FLUID_CODE_MASK != 0));
                            if hole { 3 } else { 2 }
                        };
                        cache[nslot as usize] = cv;
                    }
                    if cv == 1 {
                        continue;
                    }
                    if cv == 3 {
                        hit_mask |= 1u8 << c;
                        break 'cand;
                    }
                    if depth < SLOPE_FIND_DISTANCE && hit_mask == 0 {
                        next_q[c][nlen] = nslot;
                        nlen += 1;
                    }
                }
            }
            visited[c] = vis;
            next_len[c] = nlen as u8;
        }
        if hit_mask != 0 {
            for (c, cand) in cands[..cand_len].iter().enumerate() {
                if hit_mask & (1u8 << c) != 0 {
                    holes.push((cand.0, cand.1));
                }
            }
            return holes;
        }
        qlen = next_len;
    }

    // No hole found within SLOPE_FIND_DISTANCE in any direction: all candidates tie at 1000.
    for cand in &cands[..cand_len] {
        holes.push((cand.0, cand.1));
    }
    holes
}

/// `getSpread`: the minimum-hole-distance directions and what lands in each —
/// the landing state is `getNewLiquid` at the target, not merely amount − 1,
/// which is how converging flows take the stronger value.
fn spread_directions<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    pos: Pos,
) -> smallvec::SmallVec<[(Dir, WaterKind); 4]> {
    if !rules.has_partial_fluid_walls() {
        if let Some(finfo) = rules.fluid_info_table() {
            let b = world.bounds();
            if pos.x >= b.min.x + 5
                && pos.x <= b.max.x - 5
                && pos.z >= b.min.z + 5
                && pos.z <= b.max.z - 5
                && pos.y > b.min.y
                && pos.y < b.max.y
            {
                if let Some(base) = world.index(pos) {
                    return spread_directions_fast(
                        world.states_slice(),
                        finfo,
                        base,
                        world.size_x() as isize,
                        world.layer_stride() as isize,
                    );
                }
            }
        }
    }
    let mut best = 1000u16;
    let mut chosen: smallvec::SmallVec<[(Dir, WaterKind); 4]> = smallvec::SmallVec::new();
    for dir in HORIZONTALS {
        let target = pos.offset(dir);
        if !rules.can_pass_wall(world, pos, target, dir) {
            continue;
        }
        let t_state = world.get(target);
        let (target_water, can_replace, can_waterlog) = if t_state == StateId::AIR {
            (None, true, false)
        } else {
            if rules.is_solid_state(world, target, t_state) {
                continue;
            }
            let tw = rules.water_of_state(world, target, t_state);
            if tw.is_some_and(WaterKind::is_source) {
                continue;
            }
            let replace = tw.is_some() || rules.can_flow_into_state(world, target, t_state);
            let wl = !replace && rules.waterlogged_counterpart(world, target).is_some();
            if !replace && !wl {
                continue;
            }
            (tw, replace, wl)
        };
        let target_is_hole = is_hole(rules, world, target, target.offset(Dir::Down));
        if best == 0 && !target_is_hole {
            // Another direction already drops into a hole at distance 0;
            // any non-hole direction has distance >= 1 and cannot tie or win.
            continue;
        }
        let Some(landing) = new_liquid(rules, world, target) else {
            continue;
        };
        if !can_replace && (!can_waterlog || !landing.is_source()) {
            continue;
        }
        let _ = target_water;
        let distance = if target_is_hole {
            0
        } else {
            let limit = best.min(u16::from(SLOPE_FIND_DISTANCE)) as u8;
            slope_distance(rules, world, target, 1, dir.opposite(), limit)
        };
        if distance < best {
            chosen.clear();
        }
        if distance <= best {
            best = distance;
            chosen.push((dir, landing));
        }
    }
    chosen
}

/// `spreadToSides`: hand the slope-search winners their water.
#[inline]
fn spread_to_sides<R: FluidWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    kind: WaterKind,
) {
    let spread_amount = kind.amount().saturating_sub(WATER_DROP_OFF);
    if spread_amount == 0 {
        return;
    }
    for (dir, landing) in spread_directions(rules, ctx.world, pos) {
        let target = pos.offset(dir);
        // Water never replaces water (`WaterFluid.canBeReplacedWith`): a cell
        // that already flows finds its new level on its own tick. It still
        // counted as a way down when the directions were chosen.
        if rules.water(ctx.world, target).is_some() {
            continue;
        }
        spread_to(rules, ctx, target, landing);
    }
}

/// `spread`: down first and stop (side spread only with 3+ source neighbours);
/// otherwise sideways unless the flow is already pouring into a hole.
pub fn spread<R: FluidWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    kind: WaterKind,
) {
    // Fast flat-slice interior path covering Source, Falling, and Flowing cells
    // with zero `world.get` bounds checks for the below/horizontal checks.
    if !rules.has_partial_fluid_walls() {
        if let Some(finfo) = rules.fluid_info_table() {
        let b = ctx.world.bounds();
        if pos.x > b.min.x
            && pos.x < b.max.x
            && pos.z > b.min.z
            && pos.z < b.max.z
            && pos.y > b.min.y
        {
            if let Some(base) = ctx.world.index(pos) {
                let states = ctx.world.states_slice();
                let sx = ctx.world.size_x() as isize;
                let layer = ctx.world.layer_stride() as isize;
                let f_at = |i: usize| -> u8 {
                    finfo.get(states[i].raw() as usize).copied().unwrap_or(0)
                };
                let bf = f_at(base.wrapping_add_signed(-layer));
                let below_solid = bf & FLUID_SOLID != 0;
                let below_water = bf & FLUID_CODE_MASK != 0;
                if !below_solid && !below_water {
                    if bf & FLUID_OPEN != 0 {
                        let mut srcs = 0u32;
                        for step in [-sx, 1isize, sx, -1isize] {
                            if f_at(base.wrapping_add_signed(step)) & FLUID_CODE_MASK
                                == FLUID_CODE_SOURCE
                            {
                                srcs += 1;
                            }
                        }
                        spread_to(rules, ctx, pos.offset(Dir::Down), WaterKind::Falling);
                        if srcs >= 3 {
                            spread_to_sides(rules, ctx, pos, kind);
                        }
                        return;
                    } else if bf & FLUID_WATERLOGGABLE != 0 {
                        let below = pos.offset(Dir::Down);
                        if new_liquid(rules, ctx.world, below) == Some(WaterKind::Source) {
                            let mut srcs = 0u32;
                            for step in [-sx, 1isize, sx, -1isize] {
                                if f_at(base.wrapping_add_signed(step)) & FLUID_CODE_MASK
                                    == FLUID_CODE_SOURCE
                                {
                                    srcs += 1;
                                }
                            }
                            spread_to(rules, ctx, below, WaterKind::Source);
                            if srcs >= 3 {
                                spread_to_sides(rules, ctx, pos, kind);
                            }
                            return;
                        }
                    }
                }
                if !kind.is_source() {
                    // Below is a hole iff not solid and (water or air).
                    let below_is_hole = !below_solid && (below_water || (bf & FLUID_OPEN != 0));
                    if below_is_hole {
                        return;
                    }
                } else {
                    // Ocean-interior instant exit: all 4 horizontal neighbors are
                    // solid, source, or non-holdable blocks.
                    let blocked_h = |step: isize| -> bool {
                        let f = f_at(base.wrapping_add_signed(step));
                        (f & FLUID_SOLID != 0)
                            || (f & FLUID_CODE_MASK == FLUID_CODE_SOURCE)
                            || (f & (FLUID_OPEN | FLUID_WATERLOGGABLE | FLUID_CODE_MASK) == 0)
                    };
                    if blocked_h(-sx) && blocked_h(1) && blocked_h(sx) && blocked_h(-1) {
                        return;
                    }
                }
                spread_to_sides(rules, ctx, pos, kind);
                return;
            }
        }
        }
    }
    let below = pos.offset(Dir::Down);
    if rules.can_pass_wall(ctx.world, pos, below, Dir::Down)
        && !rules.is_solid(ctx.world, below)
        && rules.water(ctx.world, below).is_none()
    {
        let below_landing = if rules.can_flow_into(ctx.world, below) {
            Some(WaterKind::Falling)
        } else if rules.waterlogged_counterpart(ctx.world, below).is_some()
            && new_liquid(rules, ctx.world, below) == Some(WaterKind::Source)
        {
            Some(WaterKind::Source)
        } else {
            None
        };
        if let Some(landing) = below_landing {
            spread_to(rules, ctx, below, landing);
            if source_neighbour_count(rules, ctx.world, pos) >= 3 {
                spread_to_sides(rules, ctx, pos, kind);
            }
            return;
        }
    }
    if kind.is_source() || !is_hole(rules, ctx.world, pos, below) {
        spread_to_sides(rules, ctx, pos, kind);
    }
}

/// Every cell water could still enter from where it stands now, with nothing
/// else moving. Errs on the side of too many: it ignores that a stream only
/// runs towards the nearest drop.
pub(crate) fn reach<R: FluidWorld + ?Sized>(rules: &R, world: &World) -> Vec<Pos> {
    let mut amounts: std::collections::HashMap<Pos, u8, crate::pos::PosBuildHasher> =
        Default::default();
    let mut queue: std::collections::VecDeque<(Pos, u8)> = world
        .iter_non_air()
        .filter_map(|(pos, _)| Some((pos, rules.water(world, pos)?.amount())))
        .collect();
    let dry = |pos: Pos| {
        world.contains(pos)
            && rules.can_flow_into(world, pos)
            && rules.water(world, pos).is_none()
    };
    while let Some((from, amount)) = queue.pop_front() {
        let sides = HORIZONTALS.map(|dir| (from.offset(dir), amount.saturating_sub(WATER_DROP_OFF)));
        for (pos, amount) in [(from.offset(Dir::Down), 8)].into_iter().chain(sides) {
            if amount == 0 || !dry(pos) {
                continue;
            }
            // Two sources make a third.
            let amount = if source_neighbour_count(rules, world, pos) >= 2 { 8 } else { amount };
            if amounts.get(&pos).is_none_or(|&known| known < amount) {
                amounts.insert(pos, amount);
                queue.push_back((pos, amount));
            }
        }
    }
    amounts.into_keys().collect()
}

/// A water block state. One instance per `level`; the fluid tick recomputes and
/// spreads exactly as `FlowingFluid.tick` does.
pub struct Water<R: FluidWorld> {
    /// What this state holds.
    pub kind: WaterKind,
    /// The world rules.
    pub rules: R,
}

/// `BubbleColumnBlock.updateColumn`: walk upward from `pos`, converting
/// contiguous `water[level=0]` / `bubble_column` cells to `getColumnState(below)`
/// via vanilla flag-2 (`set_shape_only`) writes so side observers fire!
pub fn update_bubble_column<R: FluidWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
) {
    let cur = ctx.world.get(pos);
    let can_occupy = |s: StateId| {
        rules.bubble_column_drag(s).is_some() || rules.is_plain_water_source(s)
    };
    if !can_occupy(cur) {
        return;
    }
    let below = ctx.world.get(pos.offset(Dir::Down));
    let target = if rules.bubble_column_drag(below).is_some() {
        below
    } else if let Some(drag) = rules.bubble_source_drag(below) {
        let Some(st) = rules.bubble_state(drag) else {
            return;
        };
        st
    } else {
        let Some(st) = rules.water_state(0) else {
            return;
        };
        st
    };

    // Match `BubbleColumnBlock.updateColumn`: always write `pos` first (if changed),
    // then walk upward stopping as soon as a cell cannot occupy or already equals `target`.
    if cur != target {
        ctx.set_shape_only(pos, target);
    }
    let mut cursor = pos.offset(Dir::Up);
    while ctx.world.in_sim_bounds(cursor) {
        let s = ctx.world.get(cursor);
        if !can_occupy(s) || s == target {
            break;
        }
        ctx.set_shape_only(cursor, target);
        cursor = cursor.offset(Dir::Up);
    }
}

/// `BubbleColumnBlock`: maintains vertical bubble-column integrity and drives
/// side-watching observers via flag-2 `updateColumn` writes.
pub struct BubbleColumn<R: FluidWorld> {
    /// `true` for magma drag-down, `false` for soul-sand push-up.
    pub drag: bool,
    /// The world rules.
    pub rules: R,
}

impl<R: FluidWorld + 'static> BlockBehaviour for BubbleColumn<R> {
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        schedule_fluid(ctx, pos);
        let below = ctx.world.get(pos.offset(Dir::Down));
        let survives = self.rules.bubble_column_drag(below).is_some()
            || self.rules.bubble_source_drag(below).is_some();
        let needs_check = !survives
            || from == Dir::Down
            || (from == Dir::Up
                && self
                    .rules
                    .is_plain_water_source(ctx.world.get(pos.offset(Dir::Up))));
        if needs_check {
            ctx.schedule(
                pos,
                BUBBLE_COLUMN_CHECK_PERIOD,
                crate::schedule::TickPriority::Normal,
            );
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        update_bubble_column(&self.rules, ctx, pos);
    }

    fn on_fluid_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let _ = self.drag;
        spread(&self.rules, ctx, pos, WaterKind::Source);
    }

    fn name(&self) -> &'static str {
        "bubble_column"
    }
}

impl<R: FluidWorld + 'static> BlockBehaviour for Water<R> {
    fn on_state_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        // `LiquidBlock.onPlace` schedules the fluid's first tick — unguarded,
        // on every write. Without this a placed source sits inert until a
        // neighbour happens to change.
        schedule_fluid(ctx, pos);
        if self.kind.is_source()
            && self
                .rules
                .bubble_source_drag(ctx.world.get(pos.offset(Dir::Down)))
                .is_some()
        {
            ctx.schedule(
                pos,
                BUBBLE_COLUMN_SOURCE_DELAY,
                crate::schedule::TickPriority::Normal,
            );
        }
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        // LiquidBlock reacts to any neighbour change by scheduling a fluid tick.
        schedule_fluid(ctx, pos);
        if self.kind.is_source()
            && self
                .rules
                .bubble_source_drag(ctx.world.get(pos.offset(Dir::Down)))
                .is_some()
        {
            ctx.schedule(
                pos,
                BUBBLE_COLUMN_SOURCE_DELAY,
                crate::schedule::TickPriority::Normal,
            );
        }
    }

    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, from: Dir) {
        if self.kind.is_source() {
            schedule_fluid(ctx, pos);
            if from == Dir::Down
                && self
                    .rules
                    .bubble_source_drag(ctx.world.get(pos.offset(Dir::Down)))
                    .is_some()
            {
                ctx.schedule(
                    pos,
                    BUBBLE_COLUMN_SOURCE_DELAY,
                    crate::schedule::TickPriority::Normal,
                );
            }
        }
    }

    fn on_scheduled_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if self.kind.is_source()
            && self
                .rules
                .bubble_source_drag(ctx.world.get(pos.offset(Dir::Down)))
                .is_some()
        {
            update_bubble_column(&self.rules, ctx, pos);
        }
    }

    fn on_fluid_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let mut kind = self.kind;
        if !kind.is_source() {
            let computed = if !self.rules.has_partial_fluid_walls() {
                if let Some(finfo) = self.rules.fluid_info_table() {
                    let b = ctx.world.bounds();
                    if pos.x > b.min.x
                        && pos.x < b.max.x
                        && pos.z > b.min.z
                        && pos.z < b.max.z
                        && pos.y > b.min.y
                        && pos.y < b.max.y
                    {
                        if let Some(base) = ctx.world.index(pos) {
                            new_liquid_fast(
                                ctx.world.states_slice(),
                                finfo,
                                base,
                                ctx.world.size_x() as isize,
                                ctx.world.layer_stride() as isize,
                            )
                        } else {
                            new_liquid(&self.rules, ctx.world, pos)
                        }
                    } else {
                        new_liquid(&self.rules, ctx.world, pos)
                    }
                } else {
                    new_liquid(&self.rules, ctx.world, pos)
                }
            } else {
                new_liquid(&self.rules, ctx.world, pos)
            };
            match computed {
                None => {
                    // Emptied. Vanilla sets air (loud) and the subsequent
                    // spread of an empty fluid does nothing.
                    ctx.set(pos, StateId::AIR);
                    return;
                }
                Some(new_kind) if new_kind != kind => {
                    if let Some(state) = self.rules.water_state(new_kind.legacy_level()) {
                        ctx.set(pos, state);
                        ctx.schedule_fluid(pos, WATER_TICK_DELAY);
                        kind = new_kind;
                    }
                }
                _ => {}
            }
        }
        spread(&self.rules, ctx, pos, kind);
    }

    fn name(&self) -> &'static str {
        "water"
    }
}

/// An otherwise-inert waterlogged block (stairs, slabs, chains, etc.):
/// schedules water spread on shape updates and spreads source water on fluid ticks.
pub struct WaterloggedInert<R: FluidWorld> {
    /// The world rules.
    pub rules: R,
}

impl<R: FluidWorld + 'static> BlockBehaviour for WaterloggedInert<R> {
    fn on_shape_update(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        schedule_fluid(ctx, pos);
    }

    fn on_fluid_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        spread(&self.rules, ctx, pos, WaterKind::Source);
    }

    fn name(&self) -> &'static str {
        "waterlogged"
    }
}

/// A lava block state (`minecraft:lava`, Overworld rules: 30-tick delay, drop-off 2,
/// slope find distance 2, no infinite source conversion, water/ice reactions).
pub struct Lava<R: FluidWorld> {
    /// What this state holds.
    pub kind: WaterKind,
    /// The world rules.
    pub rules: R,
}

/// `LiquidBlock.shouldSpreadLiquid` for lava: checks UP and the four horizontals
/// (`POSSIBLE_FLOW_DIRECTIONS` opposites) for water (source -> obsidian, flowing ->
/// cobblestone) or blue ice over soul soil (-> basalt). Returns `false` if converted.
fn should_spread_lava<R: FluidWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    kind: WaterKind,
) -> bool {
    let is_soul_soil = rules.is_soul_soil(ctx.world.get(pos.offset(Dir::Down)));
    for dir in [Dir::Up, Dir::North, Dir::South, Dir::West, Dir::East] {
        let neighbor = pos.offset(dir);
        if rules.water(ctx.world, neighbor).is_some() {
            let target = if kind.is_source() {
                rules.obsidian_state()
            } else {
                rules.cobblestone_state()
            };
            if let Some(solid) = target {
                ctx.set(pos, solid);
            }
            return false;
        }
        if is_soul_soil && rules.is_blue_ice(ctx.world.get(neighbor)) {
            if let Some(basalt) = rules.basalt_state() {
                ctx.set(pos, basalt);
            }
            return false;
        }
    }
    true
}

#[inline]
fn can_lava_pass_through<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    from: Pos,
    pos: Pos,
    dir: Dir,
) -> bool {
    if !rules.can_pass_wall(world, from, pos, dir) {
        return false;
    }
    let state = world.get(pos);
    if state == StateId::AIR {
        return true;
    }
    if rules.is_solid_state(world, pos, state) {
        return false;
    }
    match rules.lava(world, pos) {
        Some(kind) => !kind.is_source(),
        None => rules.can_flow_into_state(world, pos, state),
    }
}

#[inline]
fn is_lava_hole<R: FluidWorld + ?Sized>(rules: &R, world: &World, from: Pos, below: Pos) -> bool {
    if !rules.can_pass_wall(world, from, below, Dir::Down) {
        return false;
    }
    let state = world.get(below);
    if state == StateId::AIR {
        return true;
    }
    if rules.is_solid_state(world, below, state) {
        return false;
    }
    rules.lava(world, below).is_some() || rules.can_flow_into_state(world, below, state)
}

#[inline]
fn lava_source_neighbour_count<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    pos: Pos,
) -> usize {
    HORIZONTALS
        .iter()
        .filter(|dir| {
            let n = pos.offset(**dir);
            rules.can_pass_wall(world, pos, n, **dir)
                && rules.lava(world, n).is_some_and(WaterKind::is_source)
        })
        .count()
}

fn new_lava_liquid<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    pos: Pos,
) -> Option<WaterKind> {
    let mut strongest = 0u8;
    for dir in HORIZONTALS {
        let n = pos.offset(dir);
        if !rules.can_pass_wall(world, pos, n, dir) {
            continue;
        }
        if let Some(kind) = rules.lava(world, n) {
            strongest = strongest.max(kind.amount());
        }
    }
    let above = pos.offset(Dir::Up);
    if rules.can_pass_wall(world, pos, above, Dir::Up) && rules.lava(world, above).is_some() {
        return Some(WaterKind::Falling);
    }
    let amount = strongest.saturating_sub(LAVA_DROP_OFF);
    (amount > 0).then_some(WaterKind::Flowing(amount))
}

fn lava_slope_distance<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    pos: Pos,
    depth: u8,
    excluding: Dir,
    max_depth: u8,
) -> u16 {
    let mut best = 1000u16;
    let mut limit = max_depth;
    for dir in HORIZONTALS {
        if dir == excluding {
            continue;
        }
        let target = pos.offset(dir);
        if !can_lava_pass_through(rules, world, pos, target, dir) {
            continue;
        }
        if is_lava_hole(rules, world, target, target.offset(Dir::Down)) {
            return u16::from(depth);
        }
        if depth < limit {
            let sub = lava_slope_distance(rules, world, target, depth + 1, dir.opposite(), limit);
            if sub < best {
                best = sub;
                if best <= u16::from(depth) {
                    return best;
                }
                limit = limit.min((best - 1) as u8);
            }
        }
    }
    best
}

fn spread_lava_directions<R: FluidWorld + ?Sized>(
    rules: &R,
    world: &World,
    pos: Pos,
) -> smallvec::SmallVec<[(Dir, WaterKind); 4]> {
    let mut best = 1000u16;
    let mut chosen: smallvec::SmallVec<[(Dir, WaterKind); 4]> = smallvec::SmallVec::new();
    for dir in HORIZONTALS {
        let target = pos.offset(dir);
        if !can_lava_pass_through(rules, world, pos, target, dir) {
            continue;
        }
        let target_is_hole = is_lava_hole(rules, world, target, target.offset(Dir::Down));
        if best == 0 && !target_is_hole {
            continue;
        }
        let Some(landing) = new_lava_liquid(rules, world, target) else {
            continue;
        };
        let distance = if target_is_hole {
            0
        } else {
            let limit = best.min(u16::from(LAVA_SLOPE_FIND_DISTANCE)) as u8;
            lava_slope_distance(rules, world, target, 1, dir.opposite(), limit)
        };
        if distance < best {
            chosen.clear();
        }
        if distance <= best {
            best = distance;
            chosen.push((dir, landing));
        }
    }
    chosen
}

fn spread_lava_to_sides<R: FluidWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    kind: WaterKind,
) {
    let spread_amount = kind.amount().saturating_sub(LAVA_DROP_OFF);
    if spread_amount == 0 {
        return;
    }
    for (dir, landing) in spread_lava_directions(rules, ctx.world, pos) {
        let target = pos.offset(dir);
        if rules.lava(ctx.world, target).is_some() {
            continue;
        }
        if let Some(state) = rules.lava_state(landing.legacy_level()) {
            ctx.set(target, state);
        }
    }
}

fn spread_lava<R: FluidWorld + ?Sized>(
    rules: &R,
    ctx: &mut TickCtx<'_>,
    pos: Pos,
    kind: WaterKind,
) {
    let below = pos.offset(Dir::Down);
    if rules.can_pass_wall(ctx.world, pos, below, Dir::Down) {
        if rules.water(ctx.world, below).is_some() {
            // `LavaFluid.spreadTo` flowing DOWN onto water: turns plain water into stone.
            if rules.is_plain_water(ctx.world.get(below)) {
                if let Some(stone) = rules.stone_state() {
                    ctx.set(below, stone);
                }
            }
            return;
        }
        if !rules.is_solid(ctx.world, below)
            && rules.lava(ctx.world, below).is_none()
            && rules.can_flow_into(ctx.world, below)
        {
            if let Some(state) = rules.lava_state(WaterKind::Falling.legacy_level()) {
                ctx.set(below, state);
            }
            if lava_source_neighbour_count(rules, ctx.world, pos) >= 3 {
                spread_lava_to_sides(rules, ctx, pos, kind);
            }
            return;
        }
    }
    if kind.is_source() || !is_lava_hole(rules, ctx.world, pos, below) {
        spread_lava_to_sides(rules, ctx, pos, kind);
    }
}

impl<R: FluidWorld + 'static> BlockBehaviour for Lava<R> {
    fn on_state_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        if should_spread_lava(&self.rules, ctx, pos, self.kind) {
            ctx.schedule_fluid(pos, LAVA_TICK_DELAY);
        }
    }

    fn on_neighbor_changed(&self, ctx: &mut TickCtx<'_>, pos: Pos, _from: Dir) {
        if should_spread_lava(&self.rules, ctx, pos, self.kind) {
            ctx.schedule_fluid(pos, LAVA_TICK_DELAY);
        }
    }

    fn on_fluid_tick(&self, ctx: &mut TickCtx<'_>, pos: Pos) {
        let mut kind = self.kind;
        if !kind.is_source() {
            match new_lava_liquid(&self.rules, ctx.world, pos) {
                None => {
                    ctx.set(pos, StateId::AIR);
                    return;
                }
                Some(new_kind) if new_kind != kind => {
                    if let Some(state) = self.rules.lava_state(new_kind.legacy_level()) {
                        ctx.set(pos, state);
                        // If `on_state_changed` immediately converted this cell
                        // into cobblestone/obsidian/basalt, do not spread further.
                        if ctx.world.get(pos) != state {
                            return;
                        }
                        kind = new_kind;
                    }
                }
                _ => {}
            }
        }
        spread_lava(&self.rules, ctx, pos, kind);
    }

    fn name(&self) -> &'static str {
        "lava"
    }
}

/// The item-physics view of a cell's water surface: `FluidState.getHeight` —
/// 1.0 when the same fluid sits above, else `getOwnHeight`.
pub fn surface_height(kind: WaterKind, water_above: bool) -> f32 {
    if water_above {
        1.0
    } else {
        kind.own_height()
    }
}

/// `FlowingFluid.getFlow`: the flow vector at a water cell, from height
/// differences against the four horizontal neighbours; a falling cell walled
/// in on any side additionally pulls hard downward (−6 before normalizing).
/// Returned normalized, or zero. Height arithmetic stays in `f32`, as
/// vanilla's is, before widening into the vector.
pub fn flow_vector(
    water: &dyn Fn(Pos) -> Option<WaterKind>,
    solid: &dyn Fn(Pos) -> bool,
    pos: Pos,
) -> [f64; 3] {
    let Some(own) = water(pos) else {
        return [0.0; 3];
    };
    let own_height = own.own_height();
    let mut x = 0.0f64;
    let mut z = 0.0f64;
    for dir in HORIZONTALS {
        let neighbour = pos.offset(dir);
        let mut delta = 0.0f32;
        match water(neighbour) {
            Some(kind) => {
                delta = own_height - kind.own_height();
            }
            None => {
                // No fluid beside us: if the block there doesn't block motion
                // and water sits *below* it, the surface steps down a full
                // block — height − 8/9 against our own.
                if !solid(neighbour) {
                    if let Some(below) = water(neighbour.offset(Dir::Down)) {
                        let height = below.own_height();
                        if height > 0.0 {
                            delta = own_height - (height - 0.888_888_9);
                        }
                    }
                }
            }
        }
        if delta != 0.0 {
            let (dx, dz) = dir_step(dir);
            x += f64::from(dx) * f64::from(delta);
            z += f64::from(dz) * f64::from(delta);
        }
    }
    let mut vec = [x, 0.0, z];
    if own == WaterKind::Falling {
        for dir in HORIZONTALS {
            let neighbour = pos.offset(dir);
            if solid(neighbour) || solid(neighbour.offset(Dir::Up)) {
                vec = normalize(vec);
                vec[1] -= 6.0;
                break;
            }
        }
    }
    normalize(vec)
}

fn dir_step(dir: Dir) -> (i32, i32) {
    match dir {
        Dir::North => (0, -1),
        Dir::South => (0, 1),
        Dir::West => (-1, 0),
        Dir::East => (1, 0),
        Dir::Up | Dir::Down => (0, 0),
    }
}

fn normalize(vec: [f64; 3]) -> [f64; 3] {
    let length = (vec[0] * vec[0] + vec[1] * vec[1] + vec[2] * vec[2]).sqrt();
    if length < 1.0e-4 {
        return [0.0; 3];
    }
    [vec[0] / length, vec[1] / length, vec[2] / length]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_levels_round_trip() {
        for level in 0u8..=8 {
            let kind = WaterKind::from_level(level);
            assert_eq!(kind.legacy_level(), level, "level {level}");
        }
        assert_eq!(WaterKind::Source.amount(), 8);
        assert_eq!(WaterKind::Flowing(7).legacy_level(), 1);
        assert_eq!(WaterKind::Falling.amount(), 8);
    }

    #[test]
    fn own_height_is_amount_over_nine() {
        assert!((WaterKind::Source.own_height() - 8.0 / 9.0).abs() < 1e-6);
        assert!((WaterKind::Flowing(1).own_height() - 1.0 / 9.0).abs() < 1e-6);
    }

    #[test]
    fn bubble_column_collapses_and_reforms_driving_side_observer() {
        use crate::{Bounds, Pos, Simulation};
        let bounds = Bounds::new(Pos::new(-2, -2, -2), Pos::new(6, 10, 6));
        let mut sim = Simulation::new(bounds);
        let soul = sim.registry_mut().intern("minecraft:soul_sand").unwrap();
        let stone = sim.registry_mut().intern("minecraft:stone").unwrap();
        let bc = sim
            .registry_mut()
            .intern("minecraft:bubble_column[drag=false]")
            .unwrap();
        let water = sim.registry_mut().intern("minecraft:water[level=0]").unwrap();
        let obs = sim
            .registry_mut()
            .intern("minecraft:observer[facing=west,powered=false]")
            .unwrap();
        let lamp = sim
            .registry_mut()
            .intern("minecraft:redstone_lamp[lit=false]")
            .unwrap();
        crate::intern_companions(sim.registry_mut());

        // Enclosed 4-high bubble column over soul_sand at (2,1,2) with an
        // observer watching (2,5,2) from (3,5,2) driving a lamp at (4,5,2).
        for y in 2..=5 {
            for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                sim.world_mut().set(Pos::new(2 + dx, y, 2 + dz), stone);
            }
            sim.world_mut().set(Pos::new(2, y, 2), bc);
        }
        sim.world_mut().set(Pos::new(2, 1, 2), soul);
        sim.world_mut().set(Pos::new(3, 5, 2), obs);
        sim.world_mut().set(Pos::new(4, 5, 2), lamp);

        let mut table = std::mem::take(sim.behaviours_mut());
        crate::register_all_at(sim.registry_mut(), &mut table, Pos::new(0, 0, 0));
        *sim.behaviours_mut() = table;
        let (sol, fric, hts, webs) = crate::vanilla::physics_tables(sim.registry());
        sim.set_physics_tables(sol, fric, hts, webs);
        let (wk, bk) = crate::vanilla::fluid_tables(sim.registry());
        sim.set_fluid_tables(wk, bk);

        // Replace soul_sand with stone -> bubble column collapses to water[level=0]
        // in 5 ticks and triggers the side observer at y=5!
        sim.place_block(Pos::new(2, 1, 2), stone);
        let mut lamp_lit_on_collapse = false;
        for _ in 0..12 {
            sim.step();
            if sim.registry().descriptor(sim.world().get(Pos::new(4, 5, 2)))
                == Some("minecraft:redstone_lamp[lit=true]")
            {
                lamp_lit_on_collapse = true;
            }
        }
        assert_eq!(sim.world().get(Pos::new(2, 5, 2)), water);
        assert!(lamp_lit_on_collapse, "collapsing bubble column must fire side observer");

        // Restore soul_sand -> water column reforms to bubble_column[drag=false] in 20 ticks
        // and triggers the side observer at y=5 again!
        sim.run(10);
        sim.place_block(Pos::new(2, 1, 2), soul);
        let mut lamp_lit_on_reform = false;
        for _ in 0..28 {
            sim.step();
            if sim.registry().descriptor(sim.world().get(Pos::new(4, 5, 2)))
                == Some("minecraft:redstone_lamp[lit=true]")
            {
                lamp_lit_on_reform = true;
            }
        }
        assert_eq!(sim.world().get(Pos::new(2, 5, 2)), bc);
        assert!(lamp_lit_on_reform, "reforming bubble column must fire side observer");
    }
}
