//! Fly a contraption in `mc-tick` and say what it did.
//!
//! Every block is followed by identity, not by position: each stroke the
//! simulator dispatches is resolved again on the world as it stood at that
//! instant, and the blocks it moved carry their names along. So a report can
//! say that *this* piston jammed or *that* block was left behind, using the
//! position it had in the build that was handed in.
//!
//! # How the verdict is reached
//!
//! The run is searched backwards from its last tick for the shortest period
//! over which every block repeats its state and moves by a fixed amount. Blocks
//! moving fastest are the machine. A block that belongs to the same
//! [`Cluster`](super::adhesion::Cluster) as the machine, or that has ever been
//! moved, and does not keep pace was left behind.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use mc_tick::{
    intern_companions, register_all_at, Dir, PistonAction, Pos, PowerSource, Simulation, StateId,
    Structure, VanillaRules, MAX_PUSH_DEPTH,
};
use serde::{Deserialize, Serialize};

use super::adhesion::AdhesionReport;
use super::blocks::{cell, facing, intern, piston_kind, pos, prop, BlockMap, Cell, Grid, TraitTable};
use super::push_preview::{preview_stroke, walk_pull, walk_push, PushFailure, Stroke};
use super::SlimestoneError;

/// A block put into the world mid-run to set the machine off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kick {
    /// Where.
    pub pos: Cell,
    /// What, as a block state.
    pub block: String,
    /// The tick it is placed before.
    pub on: u64,
    /// The tick it is taken away before, or `None` to leave it standing.
    pub off: Option<u64>,
}

impl Kick {
    /// A stone placed and left. Next to an observer's face this is one pulse.
    pub fn touch(at: Cell, on: u64) -> Self {
        Self { pos: at, block: "minecraft:stone".to_string(), on, off: None }
    }

    /// A redstone block, taken away two ticks later.
    pub fn pulse(at: Cell, on: u64) -> Self {
        Self { pos: at, block: "minecraft:redstone_block".to_string(), on, off: Some(on + 2) }
    }
}

/// How the build comes into the world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// No block updates, as WorldEdit or a structure block does it. Observers
    /// stay quiet and the machine waits for a kick.
    #[default]
    Quiet,
    /// With block updates. Observers fire as they are placed.
    Updating,
}

/// What to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlightConfig {
    /// Game ticks to run. The run ends early once nothing is left to happen.
    ///
    /// A period is only recognised once it has happened twice over, and has held
    /// for forty ticks.
    pub ticks: u64,
    /// What sets it off.
    pub kicks: Vec<Kick>,
    /// How it is placed.
    pub placement: Placement,
}

impl Default for FlightConfig {
    fn default() -> Self {
        Self { ticks: 200, kicks: Vec::new(), placement: Placement::Quiet }
    }
}

impl FlightConfig {
    /// The default run, started by `kicks`.
    pub fn kicked(kicks: Vec<Kick>) -> Self {
        Self { kicks, ..Self::default() }
    }
}

/// What the machine did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Verdict {
    /// Still travelling at the end, in one piece.
    Flying,
    /// Moved and came back to where it started, and is at rest.
    Returning,
    /// Still moving, but going nowhere on average.
    Oscillating,
    /// At rest. Its displacement says how far it got: zero if it never started.
    Stalled,
    /// Part of it travelled and part of it did not.
    SplitOrSheared,
}

/// A block that did not keep up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftBehind {
    /// Where it was in the build.
    pub start: Cell,
    /// Where it ended, or `None` if it was broken.
    pub end: Option<Cell>,
    /// Its block state in the build.
    pub block: String,
}

/// What one piston was asked to do over the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PistonDuty {
    /// Where the piston was in the build.
    pub start: Cell,
    /// The way it faces.
    pub facing: String,
    /// Whether it pulls.
    pub sticky: bool,
    /// Extensions made.
    pub extends: usize,
    /// Retractions made, pulling or not.
    pub retracts: usize,
    /// Most blocks moved in one extension.
    pub max_push: usize,
    /// Most blocks moved in one retraction.
    pub max_pull: usize,
    /// Twelve less the larger of the two.
    pub headroom: usize,
}

/// A piston that had power to move and could not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JamEvent {
    /// First tick it was stuck.
    pub tick: u64,
    /// How many ticks in a row it stayed stuck.
    pub duration: u64,
    /// Where the piston was in the build.
    pub piston: Cell,
    /// Where it was when it jammed.
    pub pos: Cell,
    /// Which stroke failed. A failed pull still retracts, leaving its load.
    pub stroke: Stroke,
    /// Blocks the stroke needed to move.
    pub load: usize,
    /// The block in the way, where it was at the time.
    pub blocker_pos: Cell,
    /// What the block in the way is.
    pub blocker: String,
    /// Why it stopped the stroke.
    pub reason: PushFailure,
}

/// The machine's bounding box from this tick until the next point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrajectoryPoint {
    /// The tick just completed.
    pub tick: u64,
    /// Lowest corner.
    pub min: Cell,
    /// Highest corner.
    pub max: Cell,
}

/// The account of one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlightReport {
    /// The one-word answer.
    pub verdict: Verdict,
    /// Ticks simulated.
    pub ticks: u64,
    /// Whether the run ended because nothing was left to happen.
    pub settled: bool,
    /// How far the whole machine got, start to end. A half that is one stroke
    /// ahead when the run ends does not count until the rest catches up.
    pub displacement: Cell,
    /// Ticks per cycle once the motion repeats.
    pub period: Option<u64>,
    /// How far one cycle carries it.
    pub per_cycle: Cell,
    /// Blocks per second once the motion repeats.
    pub velocity: f64,
    /// The tick of the first stroke.
    pub first_motion: Option<u64>,
    /// Blocks that did not keep up.
    pub left_behind: Vec<LeftBehind>,
    /// Every piston, in build order.
    pub pistons: Vec<PistonDuty>,
    /// Every stroke that failed, in order.
    pub jams: Vec<JamEvent>,
    /// Bounding box of the machine. Scenery it never moved is not in it.
    pub trajectory: Vec<TrajectoryPoint>,
}

impl FlightReport {
    /// Flying, whole, and without a single jam.
    pub fn is_clean_flight(&self) -> bool {
        self.verdict == Verdict::Flying && self.left_behind.is_empty() && self.jams.is_empty()
    }
}

/// A powered piston waits this long for a passing block before it is a jam: a
/// block in flight lands two ticks after it sets off, and may be shoved again.
const MOTION_GRACE: u64 = 4;

/// Cells of open world the simulator is asked for at most: 32 MiB of states.
const MAX_VOLUME: u128 = 1 << 24;

struct Load {
    sim: Simulation,
    rules: VanillaRules,
}

fn load(blocks: &BlockMap, config: &FlightConfig) -> Result<Load, SlimestoneError> {
    let unsupported = |what: String| SlimestoneError::Unsupported(what);
    let (snbt, offset) = blocks.to_snbt();
    let structure = Structure::parse(&snbt).map_err(|e| unsupported(e.to_string()))?;
    let origin = pos(offset);
    let mut bounds = structure.bounds(4);
    let shift = |p: Pos| Pos::new(p.x + origin.x, p.y + origin.y, p.z + origin.z);
    bounds = mc_tick::Bounds::new(shift(bounds.min), shift(bounds.max));

    let (x, y, z) = bounds.size();
    // Wider than `Bounds::volume`: two world corners overflow a u64.
    if u128::from(x) * u128::from(y) * u128::from(z) > MAX_VOLUME {
        return Err(unsupported(format!("the build spans {x}x{y}x{z}, which is too much air")));
    }

    let mut sim = Simulation::new(bounds);
    {
        let (registry, world) = sim.registry_and_world_mut();
        structure.place(world, registry, origin);
        for kick in &config.kicks {
            intern(registry, &super::canonical_descriptor(&kick.block))?;
        }
    }
    intern_companions(sim.registry_mut());
    let mut table = std::mem::take(sim.behaviours_mut());
    let rules = register_all_at(sim.registry_mut(), &mut table, Pos::new(0, 0, 0));
    *sim.behaviours_mut() = table;
    if let Some(report) = sim.unknown_report() {
        return Err(unsupported(report));
    }
    let order: Vec<Pos> = structure
        .placement_order(
            mc_tick::vanilla::is_collision_full_cube,
            mc_tick::vanilla::has_dynamic_shape,
        )
        .into_iter()
        .map(shift)
        .collect();
    sim.place_on_place(&order);
    if config.placement == Placement::Updating {
        sim.settle_with_order(&order);
    }
    Ok(Load { sim, rules })
}

/// One block of the build, followed through the run.
struct Tracked {
    start: Cell,
    block: String,
    /// Where it is, or `None` once broken.
    at: Option<Pos>,
    moved: bool,
}

#[derive(Default)]
struct Strokes {
    extends: usize,
    retracts: usize,
    max_push: usize,
    max_pull: usize,
}

struct Tracker {
    /// The world as of the last change replayed.
    grid: Grid,
    blocks: Vec<Tracked>,
    /// Block index by position.
    who: HashMap<Pos, usize>,
    /// Indices into `blocks`, one per piston.
    pistons: BTreeMap<usize, Strokes>,
    /// Pistons stuck right now, and their entry in `jams`.
    stuck: HashMap<usize, usize>,
    jams: Vec<JamEvent>,
    first_motion: Option<u64>,
}

type Frame = Vec<Option<(Pos, StateId)>>;

impl Tracker {
    /// Move the names of the blocks a stroke carries.
    fn carry(&mut self, moved: &[Pos], broken: &[Pos], dir: Dir) {
        for at in broken {
            if let Some(id) = self.who.remove(at) {
                self.blocks[id].at = None;
            }
        }
        let lifted: Vec<(usize, Pos)> =
            moved.iter().filter_map(|at| Some((self.who.remove(at)?, at.offset(dir)))).collect();
        for (id, to) in lifted {
            self.who.insert(to, id);
            self.blocks[id].at = Some(to);
            self.blocks[id].moved = true;
        }
    }

    fn stroke(&mut self, event: &mc_tick::PistonEvent) {
        let (at, dir) = (event.pos, event.dir);
        let id = self.who.get(&at).copied();
        self.first_motion.get_or_insert(event.tick);
        if event.action == PistonAction::Extend {
            let walk = walk_push(&self.grid, at, dir, MAX_PUSH_DEPTH);
            debug_assert!(walk.stopped.is_none(), "the simulator made a push we refuse");
            self.carry(&walk.moved, &walk.broken, dir);
            if let Some(duty) = id.and_then(|id| self.pistons.get_mut(&id)) {
                duty.extends += 1;
                duty.max_push = duty.max_push.max(walk.moved.len());
            }
            return;
        }
        let mut pulled = 0;
        if event.sticky && event.action == PistonAction::Retract {
            // The head is gone before the pull is worked out. A block still
            // being carried is a `moving_piston` here, which is what stops a
            // short pulse from pulling it back.
            let head = self.grid.cells.remove(&at.offset(dir));
            let walk = walk_pull(&self.grid, at, dir, MAX_PUSH_DEPTH);
            if walk.stopped.is_none() {
                pulled = walk.moved.len();
                self.carry(&walk.moved, &walk.broken, dir.opposite());
            } else if let Some(id) = id {
                self.jam(id, at, dir, Stroke::Pull, event.tick);
            }
            if let Some(head) = head {
                self.grid.cells.insert(at.offset(dir), head);
            }
        }
        if let Some(duty) = id.and_then(|id| self.pistons.get_mut(&id)) {
            duty.retracts += 1;
            duty.max_pull = duty.max_pull.max(pulled);
        }
    }

    /// Record a failed stroke, returning its index, or `None` if it is fine.
    fn jam(&mut self, id: usize, at: Pos, dir: Dir, stroke: Stroke, tick: u64) -> Option<usize> {
        let preview = preview_stroke(&self.grid, at, dir, stroke);
        let blocker = preview.blocker?;
        self.jams.push(JamEvent {
            tick,
            duration: 1,
            piston: self.blocks[id].start,
            pos: cell(at),
            stroke,
            load: preview.load,
            blocker_pos: blocker.pos,
            blocker: blocker.block,
            reason: blocker.reason,
        });
        Some(self.jams.len() - 1)
    }

    /// Look for pistons that have power, are retracted, and cannot extend.
    fn check_power(&mut self, sim: &Simulation, rules: &VanillaRules, tick: u64) {
        let ids: Vec<usize> = self.pistons.keys().copied().collect();
        for id in ids {
            let waiting = self.blocks[id].at.and_then(|at| {
                let d = self.grid.descriptor(at);
                let retracted = piston_kind(d).is_some() && prop(d, "extended") == Some("false");
                let dir = facing(d).filter(|_| retracted)?;
                rules
                    .piston_is_powered(sim.world(), sim.comparator_outputs(), at, dir)
                    .then_some((at, dir))
            });
            let blocked = waiting.and_then(|(at, dir)| {
                let walk = walk_push(&self.grid, at, dir, MAX_PUSH_DEPTH);
                walk.stopped.map(|(_, reason)| (at, dir, reason))
            });
            match (blocked, self.stuck.get(&id).copied()) {
                (None, _) => {
                    self.stuck.remove(&id);
                }
                (Some((.., reason)), Some(entry)) if self.jams[entry].reason == reason => {
                    self.jams[entry].duration += 1;
                }
                (Some((at, dir, _)), _) => {
                    if let Some(entry) = self.jam(id, at, dir, Stroke::Push, tick) {
                        self.stuck.insert(id, entry);
                    }
                }
            }
        }
    }

    fn frame(&self) -> Frame {
        self.blocks
            .iter()
            .map(|b| {
                let at = b.at?;
                Some((at, self.grid.cells.get(&at).copied().unwrap_or(StateId::AIR)))
            })
            .collect()
    }
}

/// Run a build and report on its flight.
///
/// Errors when the simulator has no behaviour for a block in it, rather than
/// reporting on a machine with a dead part.
pub fn analyze(blocks: &BlockMap, config: &FlightConfig) -> Result<FlightReport, SlimestoneError> {
    let Load { mut sim, rules } = load(blocks, config)?;
    let kicks: Vec<(&Kick, StateId)> = config
        .kicks
        .iter()
        .map(|kick| {
            let block = super::canonical_descriptor(&kick.block);
            Ok((kick, intern(sim.registry_mut(), &block)?))
        })
        .collect::<Result<_, SlimestoneError>>()?;

    let mut tracker = Tracker {
        grid: Grid {
            cells: sim.world().iter_non_air().collect(),
            registry: Arc::new(sim.registry().clone()),
            traits: Arc::new(TraitTable::new(sim.registry(), &rules)),
        },
        blocks: blocks
            .iter()
            .map(|(at, d)| Tracked {
                start: at,
                block: d.to_string(),
                at: Some(pos(at)),
                moved: false,
            })
            .collect(),
        who: blocks.iter().enumerate().map(|(id, (at, _))| (pos(at), id)).collect(),
        pistons: blocks
            .iter()
            .enumerate()
            .filter(|(_, (_, d))| piston_kind(d).is_some())
            .map(|(id, _)| (id, Strokes::default()))
            .collect(),
        stuck: HashMap::new(),
        jams: Vec::new(),
        first_motion: None,
    };

    sim.record_timeline();
    let last_kick = config.kicks.iter().map(|k| k.off.unwrap_or(k.on)).max();
    let mut frames = vec![tracker.frame()];
    let (mut changes_seen, mut strokes_seen) = (0, 0);
    let mut settled = false;
    for tick in 0..config.ticks {
        if last_kick.is_none_or(|last| tick > last) && sim.is_quiescent() {
            settled = true;
            break;
        }
        for (kick, state) in &kicks {
            if kick.on == tick {
                sim.place_block(pos(kick.pos), *state);
            }
            if kick.off == Some(tick) && sim.world().get(pos(kick.pos)) == *state {
                sim.place_block(pos(kick.pos), StateId::AIR);
            }
        }
        sim.step();
        if let Some(refusal) = sim.refusal() {
            return Err(SlimestoneError::Unsupported(refusal.to_string()));
        }
        let view = sim.timeline_view().expect("recording since before the first tick");
        for event in &view.pistons[strokes_seen..] {
            for change in &view.changes[changes_seen..event.change_index] {
                apply(&mut tracker.grid, change);
            }
            changes_seen = event.change_index;
            tracker.stroke(event);
        }
        strokes_seen = view.pistons.len();
        for change in &view.changes[changes_seen..] {
            apply(&mut tracker.grid, change);
        }
        changes_seen = view.changes.len();
        tracker.check_power(&sim, &rules, tick);
        frames.push(tracker.frame());
    }
    tracker
        .jams
        .retain(|j| j.reason != PushFailure::BlockInMotion || j.duration > MOTION_GRACE);
    let clusters = AdhesionReport::of(blocks)?.clusters;
    let groups: Vec<BTreeSet<Cell>> =
        clusters.into_iter().map(|c| c.blocks.into_iter().collect()).collect();
    Ok(conclude(tracker, &frames, settled, &groups))
}

fn apply(grid: &mut Grid, change: &mc_tick::behaviour::BlockChange) {
    if change.to == StateId::AIR {
        grid.cells.remove(&change.pos);
    } else {
        grid.cells.insert(change.pos, change.to);
    }
}

fn minus(a: Pos, b: Pos) -> Cell {
    [a.x - b.x, a.y - b.y, a.z - b.z]
}

fn reach(d: Cell) -> i32 {
    d.iter().map(|n| n.abs()).sum()
}

/// A repeat has to hold for at least this many ticks. Engines pause between
/// strokes, and a pause on its own looks like a period of one.
const MIN_WINDOW: usize = 40;

/// The shortest period the end of the run repeats with, and each block's
/// movement over one. `None` for a broken block.
fn find_period(frames: &[Frame]) -> Option<(usize, Vec<Option<Cell>>)> {
    let last = frames.len() - 1;
    (1..=last / 2).find_map(|period| {
        let window = period.max(MIN_WINDOW);
        if period + window > last {
            return None;
        }
        let shift = |newer: &Frame, older: &Frame| -> Option<Vec<Option<Cell>>> {
            newer
                .iter()
                .zip(older)
                .map(|pair| match pair {
                    (Some((a, sa)), Some((b, sb))) if sa == sb => Some(Some(minus(*a, *b))),
                    (None, None) => Some(None),
                    _ => None,
                })
                .collect()
        };
        let drift = shift(&frames[last], &frames[last - period])?;
        (1..window)
            .all(|k| shift(&frames[last - k], &frames[last - period - k]).as_ref() == Some(&drift))
            .then_some((period, drift))
    })
}

/// The movement shared by the machine: the longest, and among equals the one
/// most blocks make.
fn leading(moves: &[Option<Cell>]) -> Cell {
    let mut votes: BTreeMap<Cell, usize> = BTreeMap::new();
    for d in moves.iter().flatten() {
        *votes.entry(*d).or_insert(0) += 1;
    }
    votes.into_iter().max_by_key(|(d, n)| (reach(*d), *n)).map_or([0; 3], |(d, _)| d)
}

/// Blocks of a machine caught mid-stroke may be this far apart. At rest they may
/// not be apart at all.
const STROKE_SLACK: i32 = 2;

fn conclude(
    tracker: Tracker,
    frames: &[Frame],
    settled: bool,
    groups: &[BTreeSet<Cell>],
) -> FlightReport {
    let last = frames.len() - 1;
    let total: Vec<Option<Cell>> = tracker
        .blocks
        .iter()
        .map(|b| b.at.map(|at| minus(at, pos(b.start))))
        .collect();
    let cycle = if settled { None } else { find_period(frames) };
    let drift = cycle.as_ref().map_or([0; 3], |(_, d)| leading(d));
    let travelling = drift != [0; 3];

    // Which blocks kept pace with the machine.
    let furthest = leading(&total);
    let slack = if settled { 0 } else { STROKE_SLACK };
    let keeps_up: Vec<bool> = match &cycle {
        Some((_, d)) if travelling => d.iter().map(|d| *d == Some(drift)).collect(),
        _ => total
            .iter()
            .map(|d| d.is_some_and(|d| reach(minus(pos(d), pos(furthest))) <= slack))
            .collect(),
    };
    // A block that sat still is only missing if the machine was holding it.
    let machine: BTreeSet<Cell> = tracker
        .blocks
        .iter()
        .zip(&keeps_up)
        .filter(|(b, keeps)| **keeps && b.moved)
        .map(|(b, _)| b.start)
        .collect();
    let part_of_it = |b: &Tracked| {
        b.moved
            || b.at.is_none()
            || groups.iter().any(|g| g.contains(&b.start) && !g.is_disjoint(&machine))
    };
    let in_machine: Vec<bool> = tracker.blocks.iter().map(&part_of_it).collect();
    let left_behind: Vec<LeftBehind> = tracker
        .blocks
        .iter()
        .enumerate()
        .filter(|(id, _)| in_machine[*id] && !keeps_up[*id])
        .map(|(_, b)| LeftBehind {
            start: b.start,
            end: b.at.map(cell),
            block: b.block.clone(),
        })
        .collect();

    let displacement = total
        .iter()
        .enumerate()
        .filter(|(id, _)| in_machine[*id] && keeps_up[*id])
        .filter_map(|(_, d)| *d)
        .min_by_key(|d| reach(*d))
        .unwrap_or([0; 3]);
    let in_motion = !settled && cycle.as_ref().is_none_or(|(period, _)| *period > 1);
    let verdict = if tracker.first_motion.is_none() {
        Verdict::Stalled
    } else if !left_behind.is_empty() {
        Verdict::SplitOrSheared
    } else if travelling || (in_motion && cycle.is_none() && displacement != [0; 3]) {
        Verdict::Flying
    } else if in_motion {
        Verdict::Oscillating
    } else if displacement == [0; 3] && tracker.blocks.iter().any(|b| b.moved) {
        Verdict::Returning
    } else {
        Verdict::Stalled
    };

    // A machine that never stirred still has a place.
    let still = !in_machine.contains(&true);
    let mut trajectory: Vec<TrajectoryPoint> = Vec::new();
    for (tick, frame) in frames.iter().enumerate() {
        let mut cells = frame
            .iter()
            .enumerate()
            .filter(|(id, _)| still || (in_machine[*id] && keeps_up[*id]))
            .filter_map(|(_, seen)| seen.map(|(at, _)| cell(at)));
        let Some(first) = cells.next() else { break };
        let (min, max) = cells.fold((first, first), |(lo, hi), at| {
            (
                std::array::from_fn(|i| lo[i].min(at[i])),
                std::array::from_fn(|i| hi[i].max(at[i])),
            )
        });
        if trajectory.last().is_none_or(|p| (p.min, p.max) != (min, max)) {
            trajectory.push(TrajectoryPoint { tick: tick as u64, min, max });
        }
    }

    let period = cycle.filter(|(period, _)| *period > 1).map(|(period, _)| period as u64);
    let pistons = tracker
        .pistons
        .iter()
        .map(|(id, duty)| {
            let b = &tracker.blocks[*id];
            PistonDuty {
                start: b.start,
                facing: prop(&b.block, "facing").unwrap_or_default().to_string(),
                sticky: piston_kind(&b.block) == Some(true),
                extends: duty.extends,
                retracts: duty.retracts,
                max_push: duty.max_push,
                max_pull: duty.max_pull,
                headroom: MAX_PUSH_DEPTH - duty.max_push.max(duty.max_pull),
            }
        })
        .collect();
    FlightReport {
        verdict,
        ticks: last as u64,
        settled,
        displacement,
        period,
        per_cycle: drift,
        velocity: period.map_or(0.0, |p| {
            let square: i32 = drift.iter().map(|n| n * n).sum();
            f64::from(square).sqrt() * 20.0 / p as f64
        }),
        first_motion: tracker.first_motion,
        left_behind,
        pistons,
        jams: tracker.jams,
        trajectory,
    }
}

#[cfg(test)]
mod tests {
    use super::super::ir::SlimeIr;
    use super::*;

    fn blocks(text: &str) -> BlockMap {
        SlimeIr::parse(text).unwrap().to_blocks().unwrap()
    }

    /// The six-block engine recorded in the game in `mc-tick`'s `flying_kick`
    /// capture, with the same kick.
    const CAPTURED: &str = "<O S  <S\n.  >S S  >O";

    fn captured_kick() -> Vec<Kick> {
        vec![Kick::pulse([1, 1, 1], 2)]
    }

    #[test]
    fn the_engine_captured_from_the_game_flies() {
        let r = analyze(&blocks(CAPTURED), &FlightConfig::kicked(captured_kick())).unwrap();
        assert!(r.is_clean_flight(), "{r:#?}");
        assert_eq!((r.period, r.per_cycle, r.velocity), (Some(10), [1, 0, 0], 2.0));
        assert_eq!((r.first_motion, r.settled, r.ticks), (Some(2), false, 200));
        // One entry a move, always forward.
        assert!(r.trajectory.windows(2).all(|w| w[0].tick < w[1].tick && w[0].max <= w[1].max));
        assert_eq!(r.trajectory[0].min, [0, 0, 0]);
    }

    /// Following the blocks must not change what they do, and must end with
    /// them where the simulator has them.
    #[test]
    fn the_report_matches_an_unwatched_run() {
        let map = blocks(CAPTURED);
        let config = FlightConfig { ticks: 97, ..FlightConfig::kicked(captured_kick()) };
        let report = analyze(&map, &config).unwrap();

        let Load { mut sim, .. } = load(&map, &config).unwrap();
        let power = sim.registry_mut().intern("minecraft:redstone_block").unwrap();
        for tick in 0..97 {
            match tick {
                2 => sim.place_block(Pos::new(1, 1, 1), power),
                4 => sim.place_block(Pos::new(1, 1, 1), StateId::AIR),
                _ => {}
            }
            sim.step();
        }
        let mut lo = [i32::MAX; 3];
        let mut hi = [i32::MIN; 3];
        for (at, state) in sim.world().iter_non_air() {
            // Heads are not blocks of the build.
            if sim.registry().descriptor(state).is_some_and(|d| d.contains("piston_head")) {
                continue;
            }
            for i in 0..3 {
                lo[i] = lo[i].min(cell(at)[i]);
                hi[i] = hi[i].max(cell(at)[i]);
            }
        }
        let end = report.trajectory.last().unwrap();
        assert_eq!((end.min, end.max), (lo, hi));
    }

    #[test]
    fn a_machine_nobody_starts_is_stalled_where_it_stands() {
        let r = analyze(&blocks(CAPTURED), &FlightConfig::default()).unwrap();
        assert_eq!((r.verdict, r.settled, r.displacement), (Verdict::Stalled, true, [0; 3]));
        assert_eq!((r.first_motion, r.jams.len(), r.left_behind.len()), (None, 0, 0));
        assert_eq!(r.trajectory.len(), 1);
    }

    /// `mc-tick`'s `flying_machine` capture: the game splits this one in two.
    #[test]
    fn the_machine_the_game_breaks_is_reported_broken() {
        let config = FlightConfig { placement: Placement::Updating, ..FlightConfig::default() };
        let r = analyze(&blocks("<O S >S <S S >O"), &config).unwrap();
        assert_eq!(r.verdict, Verdict::SplitOrSheared, "{r:#?}");
        assert!(r.settled);
        assert_eq!(r.left_behind.len(), 3);
        assert_eq!(r.displacement, [1, 0, 0]);
    }

    #[test]
    fn a_wall_jams_the_push_and_is_named() {
        let r = analyze(
            &blocks("<O S <S . . . .\n. >S S >O . . #"),
            &FlightConfig::kicked(captured_kick()),
        )
        .unwrap();
        assert_eq!((r.verdict, r.settled, r.displacement), (Verdict::Stalled, true, [2, 0, 0]));
        let jam = &r.jams[0];
        assert_eq!((jam.piston, jam.pos), ([1, 0, 1], [3, 0, 1]));
        assert_eq!((jam.blocker_pos, jam.blocker.as_str()), ([6, 0, 1], "minecraft:obsidian"));
        assert_eq!(jam.reason, PushFailure::ImmovableBlock);
    }

    #[test]
    fn a_piston_driven_back_and_forth_oscillates_or_returns() {
        let one = analyze(&blocks(">S C"), &FlightConfig::kicked(vec![Kick::pulse([0, 1, 0], 1)]));
        // Two ticks of power is a short pulse: the block is dropped one ahead.
        assert_eq!(one.unwrap().verdict, Verdict::SplitOrSheared);
        let slow = Kick { off: Some(9), ..Kick::pulse([0, 1, 0], 1) };
        let r = analyze(&blocks(">S C"), &FlightConfig::kicked(vec![slow])).unwrap();
        assert_eq!((r.verdict, r.displacement), (Verdict::Returning, [0; 3]), "{r:#?}");
        assert_eq!((r.pistons[0].max_push, r.pistons[0].max_pull), (1, 1));
    }

    #[test]
    fn a_pull_over_the_limit_is_a_jam_that_leaves_the_load() {
        // Twelve go out: eleven slime and the block beside the first. That puts
        // the last slime next to a thirteenth, and thirteen do not come home.
        let map = blocks(">S S S S S S S S S S S S\n. C . . . . . . . . . . C");
        let hold = Kick { off: Some(9), ..Kick::pulse([0, 1, 0], 1) };
        let r = analyze(&map, &FlightConfig::kicked(vec![hold])).unwrap();
        assert_eq!((r.pistons[0].max_push, r.pistons[0].max_pull), (12, 0));
        assert_eq!((r.pistons[0].extends, r.pistons[0].retracts), (1, 1));
        assert_eq!(r.jams.len(), 1, "{r:#?}");
        let jam = &r.jams[0];
        assert_eq!((jam.stroke, jam.load, jam.piston), (Stroke::Pull, 13, [0, 0, 0]));
        assert_eq!(jam.reason, PushFailure::PushLimitExceeded);
        assert_eq!(r.verdict, Verdict::SplitOrSheared);
    }

    #[test]
    fn blocks_worlds_apart_are_an_error_not_an_allocation() {
        const EDGE: i32 = 30_000_000;
        for (from, to) in [([0; 3], [9000, 200, 9000]), ([-EDGE; 3], [EDGE; 3])] {
            let far: BlockMap = [(from, "stone"), (to, "stone")].into_iter().collect();
            assert!(matches!(
                analyze(&far, &FlightConfig::default()),
                Err(SlimestoneError::Unsupported(_))
            ));
        }
    }

    #[test]
    fn a_block_the_simulator_does_not_know_is_an_error() {
        let map = blocks("X1 S\nX1 = somemod:widget");
        assert!(matches!(
            analyze(&map, &FlightConfig::default()),
            Err(SlimestoneError::Unsupported(_))
        ));
    }
}
