//! Recolour an overweight assembly so that its pistons can move it.
//!
//! Slime does not stick to honey. A blob of slime too heavy for one piston can
//! often be cut into lighter islands by turning some of it to honey, without
//! moving a single block. [`optimize_adhesion`] finds such a colouring.
//!
//! # What counts as solved
//!
//! Every piston must be able to make its strokes under the limit, counting each
//! block exactly as [`push_preview`](super::push_preview) does: glazed
//! terracotta caught between two moving blocks, blocks shoved in line, all of it.
//!
//! A piston may have to wait for its turn. In a train of three segments the
//! middle one cannot back up until the last one has, so a stroke that is blocked
//! as built is tried again with every part some other piston can clear away
//! already gone. What comes back on a pull is counted the same way, with the parts
//! other pistons move taken to keep step. A row of thirteen blocks in front of one piston stays unsolved,
//! and rightly: colour does not matter to a block pushed from behind.
//!
//! An island no piston reaches has no stroke to measure. Its own size is held to
//! the limit instead.
//!
//! # What is preferred
//!
//! Among solutions, in this order: every island driven by a piston, no block torn
//! between two islands, fewest islands, fewest blocks changed. The search is
//! deterministic but not exhaustive; it promises a colouring that works, not the
//! best one there is.
//!
//! # Redstone
//!
//! Slime conducts a signal and honey does not. A slime block that an observer,
//! repeater, or comparator points into is therefore never recoloured.

use std::collections::{BTreeSet, HashMap};

use mc_tick::piston::Sticky;
use mc_tick::{Dir, Pos, StateId, ALL_DIRS, MAX_PUSH_DEPTH};
use serde::{Deserialize, Serialize};

use super::adhesion::{AdhesionReport, Island};
use super::blocks::{cell, facing, name, pos, step, BlockMap, Cell, Grid};
use super::push_preview::{before_pull, walk_pull, walk_push, PushFailure, Walk};
use super::SlimestoneError;

const SLIME: &str = "minecraft:slime_block";
const HONEY: &str = "minecraft:honey_block";

/// What a colouring has to achieve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdhesionGoal {
    /// Most blocks a stroke may move. Set it under twelve to leave room for
    /// payload; anything over twelve is treated as twelve.
    pub limit: usize,
    /// Sticky blocks that must stay as they are.
    pub keep: Vec<Cell>,
}

impl Default for AdhesionGoal {
    fn default() -> Self {
        Self { limit: MAX_PUSH_DEPTH, keep: Vec::new() }
    }
}

/// What one piston moves once the assembly is recoloured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedStroke {
    /// The piston base.
    pub piston: Cell,
    /// Blocks its extension moves.
    pub push: usize,
    /// Blocks its retraction moves. Zero for a plain piston.
    pub pull: usize,
    /// Whether another part must move out of the way first.
    pub waits: bool,
}

/// A colouring that satisfies the goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdhesionPlan {
    /// The whole build, recoloured.
    pub blocks: BlockMap,
    /// Cells that changed between slime and honey. Empty if nothing had to.
    pub recolored: Vec<Cell>,
    /// The islands of the result.
    pub islands: Vec<Island>,
    /// Every piston that can move something. One held fast by something no
    /// colour can change, such as obsidian, is left out.
    pub strokes: Vec<PlannedStroke>,
    /// The heaviest stroke before, over the limit if that was the problem.
    pub load_before: usize,
    /// The heaviest stroke after, or the largest island if no piston has one.
    pub load_after: usize,
}

/// Split an overweight assembly under the twelve-block limit.
///
/// A build that is already under it comes back unchanged. Errors with
/// [`SlimestoneError::Unsolvable`] when no colouring found would do.
pub fn optimize_adhesion(blocks: &BlockMap) -> Result<AdhesionPlan, SlimestoneError> {
    optimize_adhesion_with(blocks, &AdhesionGoal::default())
}

/// [`optimize_adhesion`] with a lower limit or with blocks held fixed.
pub fn optimize_adhesion_with(
    blocks: &BlockMap,
    goal: &AdhesionGoal,
) -> Result<AdhesionPlan, SlimestoneError> {
    let limit = goal.limit.min(MAX_PUSH_DEPTH);
    let problem = Problem::new(blocks, limit, &goal.keep)?;
    let original = problem.original.clone();
    let before = problem.score(&original);
    let (honey, score) =
        if before.cost.excess == 0 { (original, before.clone()) } else { problem.solve(&before) };
    if score.cost.excess > 0 {
        return Err(SlimestoneError::Unsolvable(problem.complaint(&score)));
    }

    let mut recolored = Vec::new();
    let mut out = blocks.clone();
    for (index, at) in problem.cells.iter().enumerate() {
        if honey[index] != problem.original[index] {
            recolored.push(*at);
            out.set(*at, if honey[index] { HONEY } else { SLIME });
        }
    }
    Ok(AdhesionPlan {
        islands: AdhesionReport::of(&out)?.islands,
        blocks: out,
        recolored,
        load_before: before.heaviest,
        load_after: score.heaviest,
        strokes: score.strokes,
    })
}

/// What every piston of a build moves as it is, given time to take its turn, and
/// each stroke that is refused even then: the piston, the load, and the reason.
pub(crate) fn strokes_as_built(
    blocks: &BlockMap,
) -> Result<(Vec<PlannedStroke>, Vec<Refusal>), SlimestoneError> {
    let problem = Problem::new(blocks, MAX_PUSH_DEPTH, &[])?;
    let score = problem.score(&problem.original);
    Ok((score.strokes, score.refused))
}

/// A piston, the load it was refused with, and why.
pub(crate) type Refusal = (Cell, usize, PushFailure);

/// Lower is better, first field first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Cost {
    /// Blocks over the limit, summed over strokes and undriven islands.
    excess: usize,
    undriven: usize,
    contested: usize,
    islands: usize,
    recolored: usize,
}

#[derive(Debug, Clone)]
struct Score {
    cost: Cost,
    heaviest: usize,
    strokes: Vec<PlannedStroke>,
    /// Strokes refused whatever else had moved first.
    refused: Vec<Refusal>,
    /// The worst offender: a piston, or a block of an undriven island.
    worst: Option<(Cell, usize)>,
}

struct Piston {
    at: Pos,
    dir: Dir,
    sticky: bool,
    extended: bool,
}

/// Colourings are `Vec<bool>` over `cells`, true for honey.
type Coloring = Vec<bool>;

struct Problem {
    grid: Grid,
    slime: StateId,
    honey: StateId,
    limit: usize,
    /// The sticky blocks, in position order.
    cells: Vec<Cell>,
    original: Coloring,
    locked: Vec<bool>,
    /// Sticky neighbours of each sticky block.
    beside: Vec<Vec<usize>>,
    /// Blocks each sticky block would carry, whichever colour it is.
    holds: Vec<Vec<Pos>>,
    pistons: Vec<Piston>,
}

impl Problem {
    fn new(blocks: &BlockMap, limit: usize, keep: &[Cell]) -> Result<Self, SlimestoneError> {
        // Both kinds have to be known to the tables before any block turns into
        // one, so intern them far from the build and take them out again.
        let hi = blocks.bounds().map_or([0; 3], |(_, hi)| hi);
        let spare = [[hi[0] + 2, hi[1], hi[2]], [hi[0] + 4, hi[1], hi[2]]];
        let mut with_both = blocks.clone();
        with_both.set(spare[0], SLIME);
        with_both.set(spare[1], HONEY);
        let mut grid = Grid::new(&with_both)?;
        let take = |grid: &mut Grid, at: Cell| {
            grid.cells.remove(&pos(at)).expect("it was placed a moment ago")
        };
        let slime = take(&mut grid, spare[0]);
        let honey = take(&mut grid, spare[1]);

        let kind = |at: Cell| grid.traits_at(pos(at)).sticky;
        let cells: Vec<Cell> =
            blocks.iter().map(|(at, _)| at).filter(|at| kind(*at).is_some()).collect();
        let index: HashMap<Cell, usize> =
            cells.iter().enumerate().map(|(i, at)| (*at, i)).collect();
        let around = |at: Cell| ALL_DIRS.map(|dir| step(at, dir));
        let beside = cells
            .iter()
            .map(|at| around(*at).iter().filter_map(|n| index.get(n).copied()).collect())
            .collect();
        let holds = cells
            .iter()
            .map(|at| {
                let held = around(*at).into_iter().map(pos).filter(|n| {
                    let t = grid.traits_at(*n);
                    t.sticky.is_none() && t.movable && !t.breaks && !t.push_only
                });
                held.collect()
            })
            .collect();

        let mut locked: BTreeSet<Cell> = keep.iter().copied().collect();
        locked.extend(blocks.iter().filter_map(|(at, d)| {
            // All three have their output opposite their facing.
            let source = matches!(
                name(d),
                "minecraft:observer" | "minecraft:repeater" | "minecraft:comparator"
            );
            let fed = step(at, facing(d).filter(|_| source)?.opposite());
            (kind(fed) == Some(Sticky::Slime)).then_some(fed)
        }));

        let pistons = blocks
            .pistons()
            .map(|(at, dir, sticky)| {
                let extended = blocks.get(at).is_some_and(|d| d.contains("extended=true"));
                Piston { at: pos(at), dir, sticky, extended }
            })
            .collect();
        Ok(Self {
            original: cells.iter().map(|at| kind(*at) == Some(Sticky::Honey)).collect(),
            locked: cells.iter().map(|at| locked.contains(at)).collect(),
            grid,
            slime,
            honey,
            limit,
            cells,
            beside,
            holds,
            pistons,
        })
    }

    /// The island number of each sticky block, and how many there are.
    fn islands(&self, honey: &[bool]) -> (Vec<usize>, usize) {
        let mut island = vec![usize::MAX; self.cells.len()];
        let mut count = 0;
        for start in 0..self.cells.len() {
            if island[start] != usize::MAX {
                continue;
            }
            island[start] = count;
            let mut open = vec![start];
            while let Some(at) = open.pop() {
                for next in &self.beside[at] {
                    if island[*next] == usize::MAX && honey[*next] == honey[at] {
                        island[*next] = count;
                        open.push(*next);
                    }
                }
            }
            count += 1;
        }
        (island, count)
    }

    /// Sticky blocks in the largest island.
    fn largest(&self, honey: &[bool]) -> usize {
        let (island, count) = self.islands(honey);
        let mut size = vec![0; count];
        island.iter().for_each(|id| size[*id] += 1);
        size.into_iter().max().unwrap_or(0)
    }

    fn painted(&self, honey: &[bool]) -> Grid {
        let mut grid = self.grid.clone();
        for (at, honey) in self.cells.iter().zip(honey) {
            grid.cells.insert(pos(*at), if *honey { self.honey } else { self.slime });
        }
        grid
    }

    fn score(&self, honey: &[bool]) -> Score {
        let (island, islands) = self.islands(honey);
        let who: HashMap<Pos, usize> =
            self.cells.iter().zip(&island).map(|(at, id)| (pos(*at), *id)).collect();
        let grid = self.painted(honey);

        // Everything else that can leave has left. What this piston is there to
        // move has not.
        let without = |cleared: &BTreeSet<Pos>, piston: &Piston| {
            let own = who.get(&piston.at.offset(piston.dir));
            let mut view = grid.clone();
            for at in cleared {
                if *at != piston.at && !self.held_by(*at, own, &who) {
                    view.cells.remove(at);
                }
            }
            view
        };

        // First strokes, again and again until no more of them become possible.
        let mut driven = vec![false; islands];
        let mut cleared: BTreeSet<Pos> = BTreeSet::new();
        let mut done: Vec<Option<PlannedStroke>> = vec![None; self.pistons.len()];
        let mut refused: Vec<Option<(usize, PushFailure)>> = vec![None; self.pistons.len()];
        for round in 0.. {
            let mut moved_now = Vec::new();
            for (index, piston) in self.pistons.iter().enumerate() {
                if done[index].is_some() {
                    continue;
                }
                let first = |view: &Grid| {
                    if piston.extended {
                        self.pull(view, piston)
                    } else {
                        self.push(view, piston)
                    }
                };
                let tried =
                    if round == 0 { first(&grid) } else { first(&without(&cleared, piston)) };
                match tried {
                    Ok(cells) => {
                        refused[index] = None;
                        for id in cells.iter().filter_map(|at| who.get(at)) {
                            driven[*id] = true;
                        }
                        done[index] = Some(PlannedStroke {
                            piston: cell(piston.at),
                            push: if piston.extended { 0 } else { cells.len() },
                            pull: if piston.extended { cells.len() } else { 0 },
                            waits: round > 0,
                        });
                        moved_now.extend(cells);
                    }
                    Err(why) => refused[index] = Some(why),
                }
            }
            if moved_now.is_empty() {
                break;
            }
            cleared.extend(moved_now);
        }
        // Then what each sticky piston brings back.
        for (index, piston) in self.pistons.iter().enumerate() {
            let Some(plan) = done[index].as_mut().filter(|_| piston.sticky && !piston.extended)
            else {
                continue;
            };
            match self.pull(&without(&cleared, piston), piston) {
                Ok(cells) => plan.pull = cells.len(),
                Err(why) => refused[index] = Some(why),
            }
        }

        let mut excess = 0;
        let mut worst: Option<(Cell, usize)> = None;
        let mut heaviest = 0;
        let mut over = |at: Cell, load: usize| {
            if load > self.limit {
                excess += load - self.limit;
                if worst.is_none_or(|(_, most)| load > most) {
                    worst = Some((at, load));
                }
            }
        };
        for plan in done.iter().flatten() {
            heaviest = heaviest.max(plan.push).max(plan.pull);
        }
        for (piston, refusal) in self.pistons.iter().zip(&refused) {
            // Something no colour can shift is not this solver's problem, but a
            // piston blocked by its own load is.
            let Some((load, why)) = refusal else { continue };
            match why {
                PushFailure::PushLimitExceeded => {
                    heaviest = heaviest.max(*load);
                    over(cell(piston.at), *load);
                }
                PushFailure::SelfBlocked => over(cell(piston.at), self.limit + (*load).max(1)),
                _ => {}
            }
        }

        // An island's passengers, less the pistons that are there to move it.
        let mut holders: HashMap<Pos, BTreeSet<usize>> = HashMap::new();
        for (index, held) in self.holds.iter().enumerate() {
            for at in held {
                holders.entry(*at).or_default().insert(island[index]);
            }
        }
        for piston in &self.pistons {
            if let Some(target) = who.get(&piston.at.offset(piston.dir)) {
                if let Some(ids) = holders.get_mut(&piston.at) {
                    ids.remove(target);
                }
            }
        }
        let mut size = vec![0usize; islands];
        for id in island.iter().chain(holders.values().flatten()) {
            size[*id] += 1;
        }
        let mut undriven = 0;
        for id in (0..islands).filter(|id| !driven[*id]) {
            undriven += usize::from(!self.pistons.is_empty());
            let at = self.cells[island.iter().position(|i| *i == id).expect("it has a block")];
            over(at, size[id]);
            if done.iter().all(Option::is_none) {
                heaviest = heaviest.max(size[id]);
            }
        }

        Score {
            cost: Cost {
                excess,
                undriven,
                contested: holders.values().filter(|ids| ids.len() > 1).count(),
                islands,
                recolored: honey.iter().zip(&self.original).filter(|(a, b)| a != b).count(),
            },
            heaviest,
            strokes: done.into_iter().flatten().collect(),
            refused: self
                .pistons
                .iter()
                .zip(refused)
                .filter_map(|(piston, refusal)| {
                    refusal.map(|(load, why)| (cell(piston.at), load, why))
                })
                .collect(),
            worst,
        }
    }

    /// Whether `at` is in island `own` or stuck to it.
    fn held_by(&self, at: Pos, own: Option<&usize>, who: &HashMap<Pos, usize>) -> bool {
        own.is_some()
            && (who.get(&at) == own
                || self.grid.traits_at(at).sticky.is_none()
                    && ALL_DIRS.iter().any(|dir| who.get(&at.offset(*dir)) == own))
    }

    /// The cells one extension moves.
    fn push(&self, grid: &Grid, piston: &Piston) -> Result<Vec<Pos>, (usize, PushFailure)> {
        self.judge(&|limit| walk_push(grid, piston.at, piston.dir, limit))
    }

    /// The cells one retraction moves, where they are once pushed.
    fn pull(&self, grid: &Grid, piston: &Piston) -> Result<Vec<Pos>, (usize, PushFailure)> {
        match before_pull(grid, piston.at, piston.dir, piston.extended) {
            Some(after) => self.judge(&|limit| walk_pull(&after, piston.at, piston.dir, limit)),
            None => Ok(Vec::new()),
        }
    }

    fn judge(&self, walk: &dyn Fn(usize) -> Walk) -> Result<Vec<Pos>, (usize, PushFailure)> {
        let made = walk(MAX_PUSH_DEPTH);
        let load = made.moved.len();
        match made.stopped {
            None if load <= self.limit => Ok(made.moved),
            None => Err((load, PushFailure::PushLimitExceeded)),
            // The count reached is no measure of what is needed: walk on.
            Some((_, PushFailure::PushLimitExceeded)) => {
                Err((walk(self.grid.cells.len()).moved.len(), PushFailure::PushLimitExceeded))
            }
            Some((_, why)) => Err((load, why)),
        }
    }

    fn solve(&self, before: &Score) -> (Coloring, Score) {
        // Scoring walks the whole build, so big ones get fewer tries.
        let mut budget = (4_000_000 / self.grid.cells.len().max(1)).clamp(500, 40_000);
        let mut found: Vec<(Score, Coloring)> = vec![(before.clone(), self.original.clone())];
        let mut seen: BTreeSet<Coloring> = [self.original.clone()].into();
        for seed in self.seeds() {
            for flip in [false, true] {
                let honey: Coloring = seed
                    .iter()
                    .enumerate()
                    .map(|(i, c)| if self.locked[i] { self.original[i] } else { *c != flip })
                    .collect();
                // A blob too big for its own sake is not worth a closer look.
                if budget > 0 && self.largest(&honey) <= self.limit && seen.insert(honey.clone()) {
                    budget -= 1;
                    found.push((self.score(&honey), honey));
                }
            }
        }
        found.sort_by_key(|(score, _)| score.cost);
        found.truncate(STARTS);

        let mut best: Option<(Score, Coloring)> = None;
        for (score, honey) in found {
            let (score, honey) = self.descend(score, honey, &mut budget);
            if best.as_ref().is_none_or(|(b, _)| score.cost < b.cost) {
                best = Some((score, honey));
            }
        }
        let (score, honey) = best.expect("the original is always a start");
        (honey, score)
    }

    /// Flip single blocks and whole islands for as long as it helps.
    fn descend(
        &self,
        mut score: Score,
        mut honey: Coloring,
        budget: &mut usize,
    ) -> (Score, Coloring) {
        loop {
            let (island, count) = self.islands(&honey);
            let mut moves: Vec<Vec<usize>> = (0..count).map(|_| Vec::new()).collect();
            for (index, id) in island.iter().enumerate() {
                moves[*id].push(index);
            }
            moves.retain(|cells| cells.len() > 1);
            moves.extend((0..self.cells.len()).map(|index| vec![index]));
            moves.retain(|cells| cells.iter().all(|i| !self.locked[*i]));

            let mut best: Option<(Score, Coloring)> = None;
            for cells in moves {
                if *budget == 0 {
                    break;
                }
                *budget -= 1;
                let mut next = honey.clone();
                for index in cells {
                    next[index] = !next[index];
                }
                let trial = self.score(&next);
                if trial.cost < best.as_ref().map_or(score.cost, |(b, _)| b.cost) {
                    best = Some((trial, next));
                }
            }
            match best {
                Some((s, h)) => (score, honey) = (s, h),
                None => return (score, honey),
            }
        }
    }

    /// Regular patterns to start from: stripes along each axis, and stripes
    /// along two crossed. The finest is a checkerboard, in which no two blocks
    /// stick at all, so there is always a start with no island over the limit.
    fn seeds(&self) -> Vec<Coloring> {
        let lo: Cell =
            std::array::from_fn(|i| self.cells.iter().map(|at| at[i]).min().unwrap_or(0));
        let hi: Cell =
            std::array::from_fn(|i| self.cells.iter().map(|at| at[i]).max().unwrap_or(0));
        let mut stripes: Vec<(usize, i32, i32)> = Vec::new();
        for axis in 0..3 {
            for width in 1..=(hi[axis] - lo[axis]).min(WIDEST) {
                stripes.extend((0..width).map(|shift| (axis, width, shift)));
            }
        }
        let odd = |at: &Cell, (axis, width, shift): (usize, i32, i32)| {
            ((at[axis] - lo[axis] + shift) / width) % 2 == 1
        };
        let color = |f: &dyn Fn(&Cell) -> bool| -> Coloring { self.cells.iter().map(f).collect() };
        let mut out =
            vec![color(&|at| at.iter().zip(lo).map(|(a, b)| a - b).sum::<i32>() % 2 == 1)];
        out.extend(stripes.iter().map(|s| color(&|at| odd(at, *s))));
        for (index, a) in stripes.iter().enumerate() {
            for b in stripes[index + 1..].iter().filter(|b| b.0 != a.0) {
                out.push(color(&|at| odd(at, *a) != odd(at, *b)));
            }
        }
        out
    }

    fn complaint(&self, score: &Score) -> String {
        let limit = self.limit;
        match score.worst {
            Some((at, load)) if self.pistons.iter().any(|p| cell(p.at) == at) => format!(
                "the piston at {at:?} still has to move {load} blocks at the best colouring found, over {limit}"
            ),
            Some((at, load)) => format!(
                "the island at {at:?} still weighs {load} at the best colouring found, over {limit}"
            ),
            None => format!("no colouring found keeps every stroke within {limit}"),
        }
    }
}

/// Patterns worth refining.
const STARTS: usize = 8;
/// The widest stripe tried. A wider one would be over twelve blocks in most
/// builds, and refining can still widen it.
const WIDEST: i32 = 6;

#[cfg(test)]
mod tests {
    use super::super::ir::SlimeIr;
    use super::super::kinematics::{analyze, FlightConfig};
    use super::super::modules::{dual_lane_engine, two_way_engine, Material};
    use super::*;

    fn blocks(text: &str) -> BlockMap {
        SlimeIr::parse(text).unwrap().to_blocks().unwrap()
    }

    fn slab(x: i32, y: i32, z: i32) -> BlockMap {
        let cells = (0..x).flat_map(|x| (0..y).flat_map(move |y| (0..z).map(move |z| [x, y, z])));
        cells.map(|at| (at, SLIME)).collect()
    }

    /// Nothing but slime and honey may change, and only where the plan says.
    fn assert_only_recolored(before: &BlockMap, plan: &AdhesionPlan) {
        assert_eq!(before.len(), plan.blocks.len());
        let mut changed = Vec::new();
        for ((at, was), (now_at, now)) in before.iter().zip(plan.blocks.iter()) {
            assert_eq!(at, now_at);
            if was != now {
                assert!([SLIME, HONEY].contains(&was) && [SLIME, HONEY].contains(&now));
                changed.push(at);
            }
        }
        assert_eq!(changed, plan.recolored);
    }

    #[test]
    fn a_light_build_is_left_alone() {
        for map in [two_way_engine(Dir::East, Material::Slime).blocks, slab(3, 2, 2), blocks("C")] {
            let plan = optimize_adhesion(&map).unwrap();
            assert!(plan.recolored.is_empty());
            assert_eq!(plan.blocks, map);
            assert_eq!(plan.load_before, plan.load_after);
        }
    }

    #[test]
    fn slabs_with_no_piston_are_cut_into_islands_of_twelve() {
        for (x, y, z) in [(13, 1, 1), (5, 1, 5), (4, 4, 2), (8, 3, 3)] {
            let map = slab(x, y, z);
            let plan = optimize_adhesion(&map).unwrap();
            assert_only_recolored(&map, &plan);
            assert_eq!(plan.load_before, map.len());
            assert!(plan.load_after <= 12, "{x}x{y}x{z}: {}", plan.load_after);
            assert!(plan.islands.iter().all(|i| i.size <= 12), "{x}x{y}x{z}");
            assert!(plan.islands.len() >= map.len().div_ceil(12));
            // The least that could do is a dozen each; allow it one spare cut.
            println!("{x}x{y}x{z}: {} islands", plan.islands.len());
        }
        assert_eq!(optimize_adhesion(&slab(13, 1, 1)).unwrap().islands.len(), 2);
        assert_eq!(optimize_adhesion(&slab(4, 4, 2)).unwrap().islands.len(), 3);
    }

    #[test]
    fn a_lower_limit_leaves_room_for_payload() {
        let goal = AdhesionGoal { limit: 6, ..AdhesionGoal::default() };
        let plan = optimize_adhesion_with(&slab(4, 1, 5), &goal).unwrap();
        assert!(plan.islands.iter().all(|i| i.size <= 6));
        // A limit over twelve is not one the game allows.
        let goal = AdhesionGoal { limit: 99, ..AdhesionGoal::default() };
        assert!(!optimize_adhesion_with(&slab(4, 4, 1), &goal).unwrap().recolored.is_empty());
    }

    /// Two eight-block engines side by side, all slime, are one lump. The
    /// colouring that frees them is the library's own dual-lane engine.
    #[test]
    fn two_welded_engines_are_split_into_lanes_that_fly() {
        let lanes = dual_lane_engine(Dir::East, Material::Slime);
        let mut welded = lanes.blocks.clone();
        for (at, d) in lanes.blocks.iter() {
            if d == HONEY {
                welded.set(at, SLIME);
            }
        }
        // Heavy enough that the welded pair is over the limit.
        for at in [[2, 2, 0], [3, 2, 0], [2, 1, -1], [2, 2, 1], [3, 2, 1], [2, 1, 2]] {
            welded.set(at, "cobblestone");
        }
        let kicked = FlightConfig::kicked(lanes.kicks.clone());
        assert!(!analyze(&welded, &kicked).unwrap().is_clean_flight());

        let plan = optimize_adhesion(&welded).unwrap();
        assert_only_recolored(&welded, &plan);
        assert!(plan.load_before > 12 && plan.load_after <= 12, "{plan:#?}");
        println!("{}", SlimeIr::from_blocks_in(&plan.blocks, super::super::View::Front).to_text());
        let flight = analyze(&plan.blocks, &kicked).unwrap();
        assert!(flight.is_clean_flight(), "{flight:#?}");
        assert_eq!(flight.pistons.iter().map(|p| p.max_push).max(), Some(plan.load_after));
    }

    #[test]
    fn strokes_are_counted_as_the_piston_will_make_them() {
        // Glazed terracotta sticks to nothing, but caught between two blocks
        // in line with the piston it rides along and has to be counted.
        let map = blocks(">S S G S S S\n.  S S S S S\n.  S S S S S");
        let plan = optimize_adhesion(&map).unwrap();
        assert_only_recolored(&map, &plan);
        assert_eq!(plan.strokes.len(), 1);
        let preview = super::super::preview_push(&plan.blocks, [0, 0, 0]).unwrap();
        assert!(preview.possible);
        assert_eq!(preview.load, plan.strokes[0].push);
        assert!(preview.pushed.contains(&[2, 0, 0]), "the terracotta: {preview:#?}");
        assert_eq!(plan.load_after, plan.strokes[0].push.max(plan.strokes[0].pull));
    }

    #[test]
    fn a_row_pushed_from_behind_cannot_be_solved_by_colour() {
        let err = optimize_adhesion(&blocks(">P S S S S S S S S S S S S S")).unwrap_err();
        let SlimestoneError::Unsolvable(why) = err else { panic!("{err}") };
        assert!(why.contains("[0, 0, 0]") && why.contains("13"), "{why}");
        // The same thirteen across the piston's path can be.
        let mut map = BlockMap::new();
        map.set([0, 0, 0], "piston[facing=east]");
        for z in -6..8 {
            map.set([1, 0, z], SLIME);
        }
        let plan = optimize_adhesion(&map).unwrap();
        assert_eq!((plan.load_before, plan.load_after <= 12), (14, true));
    }

    #[test]
    fn slime_that_carries_a_signal_and_blocks_kept_are_not_touched() {
        let mut map = slab(5, 1, 5);
        map.set([-1, 0, 2], "observer[facing=west]");
        let goal = AdhesionGoal { keep: vec![[4, 0, 4], [0, 0, 0]], ..AdhesionGoal::default() };
        let plan = optimize_adhesion_with(&map, &goal).unwrap();
        for at in [[0, 0, 2], [4, 0, 4], [0, 0, 0]] {
            assert_eq!(plan.blocks.get(at), Some(SLIME), "{at:?}");
        }
        assert!(plan.islands.iter().all(|i| i.size <= 12));

        // With everything held there is nothing to try.
        let all = AdhesionGoal {
            keep: map.iter().map(|(at, _)| at).collect(),
            ..AdhesionGoal::default()
        };
        assert!(matches!(optimize_adhesion_with(&map, &all), Err(SlimestoneError::Unsolvable(_))));
    }

    #[test]
    fn a_piston_held_by_obsidian_is_not_blamed_on_colour() {
        let plan = optimize_adhesion(&blocks(">P S #")).unwrap();
        assert!(plan.recolored.is_empty() && plan.strokes.is_empty());
    }

    #[test]
    fn the_same_build_always_gets_the_same_answer() {
        let map = slab(6, 2, 4);
        assert_eq!(optimize_adhesion(&map).unwrap(), optimize_adhesion(&map).unwrap());
    }
}
