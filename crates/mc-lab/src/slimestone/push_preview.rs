//! What one piston stroke moves, and the exact block that stops it.
//!
//! This walks a structure the way vanilla's `PistonStructureResolver` does:
//! back along the sticky chain, forward to the first gap, then sideways from
//! each sticky block. The differential tests at the bottom hold it to
//! `mc-tick`'s own resolver, cell for cell and in the same order.

use mc_tick::piston::adheres;
use mc_tick::{Dir, Pos, ALL_DIRS, MAX_PUSH_DEPTH};
use serde::{Deserialize, Serialize};

use super::blocks::{cell, facing, name, piston_kind, pos, prop, BlockMap, Cell, Grid};
use super::SlimestoneError;

/// How far past twelve a refused stroke is measured, so a report can say
/// "needs 15" without walking a slime floor forever.
const MEASURE_LIMIT: usize = 4096;

/// Which half of a piston's cycle is being previewed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stroke {
    /// Extension.
    Push,
    /// Retraction of a sticky piston.
    Pull,
}

/// Why a stroke cannot move its structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PushFailure {
    /// The structure needs more than twelve blocks moved.
    PushLimitExceeded,
    /// An obsidian, bedrock, or block-entity block is in the way.
    ImmovableBlock,
    /// An extended piston or its head is in the way.
    ExtendedPiston,
    /// The structure runs back into the piston that is moving it.
    SelfBlocked,
    /// Another piston is still carrying a block through the way. Clears itself.
    BlockInMotion,
}

/// The block a stroke stopped at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushBlocker {
    /// Where it is. For [`PushFailure::PushLimitExceeded`], the thirteenth block.
    pub pos: Cell,
    /// Its block state.
    pub block: String,
    /// What makes it a blocker.
    pub reason: PushFailure,
}

/// Why a retracting piston leaves the block in front of it where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusedPullReason {
    /// Glazed terracotta: can be pushed, never pulled.
    PushOnly,
    /// Cannot be moved at all.
    Immovable,
    /// Breaks when pushed, and a pull does not break blocks.
    Breakable,
}

/// The block a retraction withdraws from without pulling.
///
/// Not a failure. The piston still retracts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedPull {
    /// Where it stands.
    pub pos: Cell,
    /// Its block state.
    pub block: String,
    /// Why it stays.
    pub reason: RefusedPullReason,
}

/// The full account of one stroke.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushPreview {
    /// The piston base.
    pub piston: Cell,
    /// Which stroke.
    pub stroke: Stroke,
    /// The direction blocks travel, as a `facing` name.
    pub direction: String,
    /// Whether the structure moves. A pull with nothing to pull is possible.
    pub possible: bool,
    /// Cells that move, in vanilla's order. Empty when the stroke is refused.
    pub pushed: Vec<Cell>,
    /// Cells the stroke breaks.
    pub broken: Vec<Cell>,
    /// Blocks the stroke has to move: over twelve when that is what refuses it,
    /// and the count reached so far when something else does.
    pub load: usize,
    /// Always twelve; here so a report reads on its own.
    pub limit: usize,
    /// `limit - load`, negative when over.
    pub headroom: i64,
    /// What refused the stroke.
    pub blocker: Option<PushBlocker>,
    /// The block a pull withdraws from.
    pub refused_pull: Option<RefusedPull>,
}

/// Both strokes of one piston.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PistonPreview {
    /// The piston base.
    pub pos: Cell,
    /// The way it faces.
    pub facing: String,
    /// Whether it pulls.
    pub sticky: bool,
    /// Whether it is already extended, in which case it cannot push again.
    pub extended: bool,
    /// The extension, or `None` when already extended.
    pub push: Option<PushPreview>,
    /// The retraction that follows, or `None` for a plain piston or one that
    /// cannot extend in the first place.
    pub pull: Option<PushPreview>,
}

/// What a walk collected, and what stopped it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Walk {
    pub moved: Vec<Pos>,
    pub broken: Vec<Pos>,
    pub stopped: Option<(Pos, PushFailure)>,
}

struct Resolver<'a> {
    grid: &'a Grid,
    piston: Pos,
    travel: Dir,
    limit: usize,
    walk: Walk,
}

impl Resolver<'_> {
    fn stop(&mut self, at: Pos, reason: PushFailure) -> bool {
        self.walk.stopped = Some((at, reason));
        false
    }

    fn refusal(&self, at: Pos) -> PushFailure {
        let block = self.grid.descriptor(at);
        match name(block) {
            "minecraft:moving_piston" => PushFailure::BlockInMotion,
            "minecraft:piston_head" => PushFailure::ExtendedPiston,
            _ if piston_kind(block).is_some() => PushFailure::ExtendedPiston,
            _ => PushFailure::ImmovableBlock,
        }
    }

    /// `PistonStructureResolver.addBlockLine`.
    fn line(&mut self, origin: Pos, face: Dir) -> bool {
        let first = self.grid.traits_at(origin);
        if first.empty
            || (face != self.travel && first.push_only)
            || !first.movable
            || first.breaks
            || origin == self.piston
            || self.walk.moved.contains(&origin)
        {
            return true;
        }
        let back = self.travel.opposite();
        let mut chain = 1usize;
        if self.walk.moved.len() + chain > self.limit {
            return self.stop(origin, PushFailure::PushLimitExceeded);
        }
        let mut previous = first.sticky;
        while previous.is_some() {
            let at = origin.offset_by(back, chain as i32);
            let next = self.grid.traits_at(at);
            if next.empty
                || !adheres(previous, next.sticky)
                || !next.movable
                || next.breaks
                || next.push_only
                || at == self.piston
            {
                break;
            }
            chain += 1;
            if self.walk.moved.len() + chain > self.limit {
                return self.stop(at, PushFailure::PushLimitExceeded);
            }
            previous = next.sticky;
        }
        self.walk
            .moved
            .extend((0..chain).rev().map(|n| origin.offset_by(back, n as i32)));

        for distance in 1.. {
            let at = origin.offset_by(self.travel, distance);
            // How many of the collected blocks this line put there.
            let added = chain + distance as usize - 1;
            if let Some(hit) = self.walk.moved.iter().position(|p| *p == at) {
                // `reorderListAtCollision`, then branch from everything up to
                // and including the run just moved ahead.
                self.walk.moved[hit..].rotate_right(added);
                let last = (hit + added).min(self.walk.moved.len() - 1);
                for index in 0..=last {
                    if !self.branch(self.walk.moved[index]) {
                        return false;
                    }
                }
                return true;
            }
            let next = self.grid.traits_at(at);
            if next.empty {
                return true;
            }
            if at == self.piston {
                return self.stop(at, PushFailure::SelfBlocked);
            }
            if !next.movable {
                return self.stop(at, self.refusal(at));
            }
            if next.breaks {
                if !self.walk.broken.contains(&at) {
                    self.walk.broken.push(at);
                }
                return true;
            }
            if self.walk.moved.len() >= self.limit {
                return self.stop(at, PushFailure::PushLimitExceeded);
            }
            self.walk.moved.push(at);
        }
        true
    }

    /// `PistonStructureResolver.addBranchingBlocks`, a no-op off sticky blocks.
    fn branch(&mut self, at: Pos) -> bool {
        let sticky = self.grid.traits_at(at).sticky;
        if sticky.is_none() {
            return true;
        }
        for dir in ALL_DIRS {
            if dir.axis() == self.travel.axis() {
                continue;
            }
            let next = at.offset(dir);
            if adheres(sticky, self.grid.traits_at(next).sticky) && !self.line(next, dir) {
                return false;
            }
        }
        true
    }

    fn run(&mut self, start: Pos, face: Dir) {
        if !self.line(start, face) {
            return;
        }
        let mut index = 0;
        while index < self.walk.moved.len() {
            if !self.branch(self.walk.moved[index]) {
                return;
            }
            index += 1;
        }
    }
}

/// Walk an extension under `limit` blocks.
pub(crate) fn walk_push(grid: &Grid, piston: Pos, facing: Dir, limit: usize) -> Walk {
    let start = piston.offset(facing);
    let first = grid.traits_at(start);
    let mut resolver =
        Resolver { grid, piston, travel: facing, limit, walk: Walk::default() };
    if !first.empty && first.breaks {
        resolver.walk.broken.push(start);
    } else if !first.empty && !first.movable {
        let reason = resolver.refusal(start);
        resolver.stop(start, reason);
    } else {
        resolver.run(start, facing);
    }
    resolver.walk
}

/// Walk a retraction under `limit` blocks. The head slot must already be empty.
pub(crate) fn walk_pull(grid: &Grid, piston: Pos, facing: Dir, limit: usize) -> Walk {
    let start = piston.offset_by(facing, 2);
    let first = grid.traits_at(start);
    let mut resolver =
        Resolver { grid, piston, travel: facing.opposite(), limit, walk: Walk::default() };
    if !first.empty && first.movable && !first.push_only {
        resolver.run(start, facing);
    }
    resolver.walk
}

/// Run the stroke, and once more without the limit when the limit refused it,
/// to learn how much it really needs.
pub(crate) fn preview_stroke(grid: &Grid, piston: Pos, facing: Dir, stroke: Stroke) -> PushPreview {
    let walk_with = match stroke {
        Stroke::Push => walk_push,
        Stroke::Pull => walk_pull,
    };
    let walk = walk_with(grid, piston, facing, MAX_PUSH_DEPTH);
    let load = match walk.stopped {
        Some((_, PushFailure::PushLimitExceeded)) => {
            walk_with(grid, piston, facing, MEASURE_LIMIT).moved.len()
        }
        _ => walk.moved.len(),
    };
    let possible = walk.stopped.is_none();
    let direction = match stroke {
        Stroke::Push => facing,
        Stroke::Pull => facing.opposite(),
    };
    let cells = |list: &[Pos]| {
        if possible {
            list.iter().map(|p| cell(*p)).collect()
        } else {
            Vec::new()
        }
    };
    PushPreview {
        piston: cell(piston),
        stroke,
        direction: direction.name().to_string(),
        possible,
        pushed: cells(&walk.moved),
        broken: cells(&walk.broken),
        load,
        limit: MAX_PUSH_DEPTH,
        headroom: MAX_PUSH_DEPTH as i64 - load as i64,
        blocker: walk.stopped.map(|(at, reason)| PushBlocker {
            pos: cell(at),
            block: grid.descriptor(at).to_string(),
            reason,
        }),
        refused_pull: (stroke == Stroke::Pull)
            .then(|| refused_pull(grid, piston.offset_by(facing, 2)))
            .flatten(),
    }
}

fn refused_pull(grid: &Grid, at: Pos) -> Option<RefusedPull> {
    let traits = grid.traits_at(at);
    let reason = if traits.empty {
        return None;
    } else if !traits.movable {
        RefusedPullReason::Immovable
    } else if traits.breaks {
        RefusedPullReason::Breakable
    } else if traits.push_only {
        RefusedPullReason::PushOnly
    } else {
        return None;
    };
    Some(RefusedPull { pos: cell(at), block: grid.descriptor(at).to_string(), reason })
}

/// The piston at `at`: facing, sticky, extended.
fn piston_at(blocks: &BlockMap, at: Cell) -> Result<(Dir, bool, bool), SlimestoneError> {
    let missing = SlimestoneError::NotAPiston(at);
    let d = blocks.get(at).ok_or_else(|| missing.clone())?;
    let sticky = piston_kind(d).ok_or_else(|| missing.clone())?;
    let dir = facing(d).ok_or(missing)?;
    Ok((dir, sticky, prop(d, "extended") == Some("true")))
}

/// The grid as it stands just before the piston's retraction moves anything.
pub(crate) fn before_pull(grid: &Grid, piston: Pos, facing: Dir, extended: bool) -> Option<Grid> {
    let mut after = grid.clone();
    if !extended {
        let walk = walk_push(grid, piston, facing, MAX_PUSH_DEPTH);
        if walk.stopped.is_some() {
            return None;
        }
        for at in walk.moved.iter().chain(&walk.broken) {
            after.cells.remove(at);
        }
        for at in &walk.moved {
            after.cells.insert(at.offset(facing), grid.cells[at]);
        }
    }
    after.cells.remove(&piston.offset(facing));
    Some(after)
}

/// Preview extending the piston at `piston`.
///
/// An extended piston is previewed as if it were retracted and its head gone.
pub fn preview_push(blocks: &BlockMap, piston: Cell) -> Result<PushPreview, SlimestoneError> {
    let (dir, _, extended) = piston_at(blocks, piston)?;
    let mut grid = Grid::new(blocks)?;
    if extended {
        grid.cells.remove(&pos(piston).offset(dir));
    }
    Ok(preview_stroke(&grid, pos(piston), dir, Stroke::Push))
}

/// Preview the retraction of the piston at `piston`, extending it first if it is
/// not extended yet. `None` for a plain piston, or one that cannot extend.
pub fn preview_pull(
    blocks: &BlockMap,
    piston: Cell,
) -> Result<Option<PushPreview>, SlimestoneError> {
    let (dir, sticky, extended) = piston_at(blocks, piston)?;
    if !sticky {
        return Ok(None);
    }
    let grid = Grid::new(blocks)?;
    Ok(before_pull(&grid, pos(piston), dir, extended)
        .map(|g| preview_stroke(&g, pos(piston), dir, Stroke::Pull)))
}

/// Preview both strokes of every piston in the build.
pub fn preview_all(blocks: &BlockMap) -> Result<Vec<PistonPreview>, SlimestoneError> {
    let grid = Grid::new(blocks)?;
    blocks
        .pistons()
        .map(|(at, dir, sticky)| {
            let extended = piston_at(blocks, at)?.2;
            Ok(PistonPreview {
                pos: at,
                facing: dir.name().to_string(),
                sticky,
                extended,
                push: (!extended).then(|| preview_stroke(&grid, pos(at), dir, Stroke::Push)),
                pull: sticky
                    .then(|| before_pull(&grid, pos(at), dir, extended))
                    .flatten()
                    .map(|g| preview_stroke(&g, pos(at), dir, Stroke::Pull)),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc_tick::piston::{resolve_pull, resolve_push};
    use mc_tick::{register_all, BehaviourTable, Bounds, StateRegistry, World};
    use std::sync::Arc;

    fn map(blocks: &[(Cell, &str)]) -> BlockMap {
        blocks.iter().copied().collect()
    }

    const PISTON: &str = "sticky_piston[facing=east]";

    #[test]
    fn twelve_moves_and_thirteen_names_the_thirteenth() {
        let mut m = map(&[([0, 0, 0], PISTON)]);
        for x in 1..=12 {
            m.set([x, 0, 0], "stone");
        }
        let ok = preview_push(&m, [0, 0, 0]).unwrap();
        assert!(ok.possible);
        assert_eq!((ok.load, ok.headroom, ok.pushed.len()), (12, 0, 12));

        for x in 13..=15 {
            m.set([x, 0, 0], "stone");
        }
        let over = preview_push(&m, [0, 0, 0]).unwrap();
        assert!(!over.possible && over.pushed.is_empty());
        assert_eq!((over.load, over.headroom), (15, -3));
        let blocker = over.blocker.unwrap();
        assert_eq!((blocker.pos, blocker.reason), ([13, 0, 0], PushFailure::PushLimitExceeded));
    }

    #[test]
    fn each_failure_names_its_block() {
        let cases = [
            ("obsidian", PushFailure::ImmovableBlock),
            ("bedrock", PushFailure::ImmovableBlock),
            ("chest[facing=north,type=single,waterlogged=false]", PushFailure::ImmovableBlock),
            ("piston[facing=up,extended=true]", PushFailure::ExtendedPiston),
            ("piston_head[facing=up]", PushFailure::ExtendedPiston),
            ("moving_piston[facing=up,type=normal]", PushFailure::BlockInMotion),
        ];
        for (block, reason) in cases {
            for at in [1, 2] {
                let mut m = map(&[([0, 0, 0], PISTON), ([1, 0, 0], "stone")]);
                m.set([at, 0, 0], block);
                let blocker = preview_push(&m, [0, 0, 0]).unwrap().blocker.unwrap();
                assert_eq!((blocker.pos, blocker.reason), ([at, 0, 0], reason), "{block}");
                assert_eq!(blocker.block, m.get([at, 0, 0]).unwrap());
            }
        }
    }

    #[test]
    fn a_structure_that_wraps_round_its_own_piston_is_self_blocked() {
        // The slime drags a line that starts behind the piston and runs into it.
        let m = map(&[
            ([0, 0, 0], PISTON),
            ([1, 0, 0], "slime_block"),
            ([1, 1, 0], "slime_block"),
            ([0, 1, 0], "slime_block"),
            ([-1, 1, 0], "slime_block"),
            ([-1, 0, 0], "stone"),
        ]);
        let blocker = preview_push(&m, [0, 0, 0]).unwrap().blocker.unwrap();
        assert_eq!((blocker.pos, blocker.reason), ([0, 0, 0], PushFailure::SelfBlocked));
    }

    #[test]
    fn slime_and_honey_part_and_glazed_terracotta_rides_only_a_push() {
        let m = map(&[
            ([0, 0, 0], PISTON),
            ([1, 0, 0], "slime_block"),
            ([1, 1, 0], "honey_block"),
            ([1, -1, 0], "stone"),
            ([1, 0, 1], "lime_glazed_terracotta"),
        ]);
        let push = preview_push(&m, [0, 0, 0]).unwrap();
        let mut moved = push.pushed.clone();
        moved.sort_unstable();
        assert_eq!(moved, [[1, -1, 0], [1, 0, 0]]);

        let glazed = map(&[([0, 0, 0], PISTON), ([1, 0, 0], "lime_glazed_terracotta")]);
        assert_eq!(preview_push(&glazed, [0, 0, 0]).unwrap().load, 1);
        let pull = preview_pull(&glazed, [0, 0, 0]).unwrap().unwrap();
        assert!(pull.possible && pull.pushed.is_empty());
        assert_eq!(pull.refused_pull.unwrap().reason, RefusedPullReason::PushOnly);
    }

    #[test]
    fn breakable_blocks_break_and_do_not_count() {
        let mut m = map(&[([0, 0, 0], PISTON)]);
        for x in 1..=12 {
            m.set([x, 0, 0], "stone");
        }
        m.set([13, 0, 0], "torch");
        let push = preview_push(&m, [0, 0, 0]).unwrap();
        assert!(push.possible);
        assert_eq!((push.load, push.broken), (12, vec![[13, 0, 0]]));
    }

    #[test]
    fn asking_about_a_block_that_is_not_a_piston_says_so() {
        let m = map(&[([0, 0, 0], "stone")]);
        assert_eq!(preview_push(&m, [0, 0, 0]), Err(SlimestoneError::NotAPiston([0, 0, 0])));
        assert_eq!(preview_pull(&m, [9, 9, 9]), Err(SlimestoneError::NotAPiston([9, 9, 9])));
    }

    /// Every stroke of random dense structures, against `mc-tick`'s resolver.
    #[test]
    fn agrees_with_mc_tick_on_random_structures() {
        const PALETTE: [&str; 13] = [
            "minecraft:slime_block",
            "minecraft:slime_block",
            "minecraft:honey_block",
            "minecraft:honey_block",
            "minecraft:stone",
            "minecraft:stone",
            "minecraft:observer[facing=up,powered=false]",
            "minecraft:lime_glazed_terracotta[facing=north]",
            "minecraft:obsidian",
            "minecraft:torch",
            "minecraft:piston[extended=true,facing=up]",
            "minecraft:piston[extended=false,facing=up]",
            "minecraft:moving_piston[facing=up,type=normal]",
        ];
        const N: i32 = 5;
        let mut registry = StateRegistry::new();
        let ids = PALETTE.map(|d| registry.intern(d).unwrap());
        let rules = register_all(&mut registry, &mut BehaviourTable::new());
        let traits = Arc::new(super::super::blocks::TraitTable::new(&registry, &rules));
        let registry = Arc::new(registry);
        let bounds = Bounds::new(Pos::new(-3, -3, -3), Pos::new(N + 3, N + 3, N + 3));

        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut roll = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) % n
        };
        let piston = Pos::new(2, 2, 2);
        let (mut moved, mut refused, mut limit, mut selfish) = (0, 0, 0, 0);
        for case in 0..6000 {
            let mut world = World::new(bounds);
            let mut grid = Grid {
                cells: Default::default(),
                registry: registry.clone(),
                traits: traits.clone(),
            };
            // Sparse and dense alike: only sparse ones stay under the limit long
            // enough to wrap round to the piston.
            let density = 1 + roll(7);
            // Most cases leave hard blocks out: they end nearly every walk early.
            let kinds = if roll(3) == 0 { 13 } else { 8 };
            for x in 0..N {
                for y in 0..N {
                    for z in 0..N {
                        let at = Pos::new(x, y, z);
                        if at == piston || roll(8) < density {
                            continue;
                        }
                        let id = ids[roll(kinds) as usize];
                        world.set(at, id);
                        grid.cells.insert(at, id);
                    }
                }
            }
            world.set(piston, ids[11]);
            grid.cells.insert(piston, ids[11]);
            for dir in ALL_DIRS {
                let ours = walk_push(&grid, piston, dir, MAX_PUSH_DEPTH);
                let theirs = resolve_push(&world, &rules, piston, dir);
                assert_eq!(ours.stopped.is_none(), theirs.possible, "case {case} push {dir:?}");
                if theirs.possible {
                    assert_eq!(ours.moved, theirs.to_push, "case {case} push {dir:?}");
                    assert_eq!(ours.broken, theirs.to_destroy, "case {case} push {dir:?}");
                    moved += usize::from(ours.moved.len() > 3);
                }
                match ours.stopped {
                    Some((_, PushFailure::PushLimitExceeded)) => limit += 1,
                    Some((_, PushFailure::SelfBlocked)) => selfish += 1,
                    Some(_) => refused += 1,
                    None => {}
                }

                // The head slot is empty by the time a pull resolves.
                let head = piston.offset(dir);
                let (kept_world, kept_grid) = (world.get(head), grid.cells.remove(&head));
                world.set(head, mc_tick::StateId::AIR);
                let ours = walk_pull(&grid, piston, dir, MAX_PUSH_DEPTH);
                let theirs = resolve_pull(&world, &rules, piston, dir);
                let ours_moves = ours.stopped.is_none() && !ours.moved.is_empty();
                assert_eq!(
                    ours_moves,
                    theirs.possible && !theirs.to_push.is_empty(),
                    "case {case} pull {dir:?}"
                );
                if ours_moves {
                    assert_eq!(ours.moved, theirs.to_push, "case {case} pull {dir:?}");
                    assert_eq!(ours.broken, theirs.to_destroy, "case {case} pull {dir:?}");
                }
                world.set(head, kept_world);
                if let Some(id) = kept_grid {
                    grid.cells.insert(head, id);
                }
            }
        }
        // The comparison is only worth something if every outcome was reached.
        assert!(
            moved > 500 && refused > 500 && limit > 500 && selfish > 20,
            "moved={moved} refused={refused} limit={limit} selfish={selfish}"
        );
    }
}
