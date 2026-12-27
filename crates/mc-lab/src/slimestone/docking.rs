//! Work out where a flying machine's docks and triggers go.
//!
//! Give [`dock_solver`] a machine, a direction, and a distance. It answers with
//! two [`Station`]s, each a list of exact coordinates:
//!
//! - **stops**: obsidian the machine comes to rest against. Obsidian because
//!   nothing sticks to it and no piston moves it.
//! - **triggers**: cells where a signal sends the docked machine off again, and
//!   which piston or observer each one acts on.
//! - **arrivals**: cells that are empty until the moment the machine docks.
//!   Point a station's observer at one to know that it is in.
//!
//! No cell of a station is ever in the machine's path, so all of it can be built
//! once and left standing.
//!
//! # How it is found
//!
//! Stops follow from the shape: one past the leading block of each row, less
//! those that turn out not to be needed. Triggers are found by trying them. Every
//! observer and piston the machine has is set off in the simulator, then pairs of
//! them, and the trigger kept is the one that takes the machine to the far dock,
//! whole, with the fewest refused strokes. The finished plan is flown out and
//! back over the full distance before it is returned.
//!
//! A machine made of several independent lanes is solved lane by lane, and all
//! the lanes are launched together.

use std::collections::{BTreeMap, BTreeSet};

use mc_tick::{Dir, ALL_DIRS};
use serde::{Deserialize, Serialize};

use super::adhesion::AdhesionReport;
use super::blocks::{facing, name, step, BlockMap, Cell};
use super::kinematics::{analyze, FlightConfig, FlightReport, Kick, Verdict};
use super::modules::MAX_DOCK_DISTANCE;
use super::SlimestoneError;

const DOCK: &str = "minecraft:obsidian";

/// How a trigger sets the machine off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    /// An observer of the machine watches this cell. Change the block in it.
    Watched,
    /// The cell touches a piston. Power it for two ticks, no longer: a held
    /// signal makes a sticky piston take its load back. Obsidian with an
    /// observer's output against it does this, and stays out of the way.
    Pulse,
}

/// One cell of a station that sets the docked machine off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trigger {
    /// Where to act.
    pub pos: Cell,
    /// What to do there.
    pub kind: TriggerKind,
    /// Ticks to wait after the station's first trigger.
    pub delay: u64,
    /// The observer or piston it acts on, where it is while docked here.
    pub device: Cell,
}

/// What stands at one end of the line.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Station {
    /// Obsidian the machine stops against.
    pub stops: Vec<Cell>,
    /// What sends it to the other end.
    pub triggers: Vec<Trigger>,
    /// Cells the machine fills only by docking.
    pub arrivals: Vec<Cell>,
}

impl Station {
    /// The triggers as kicks, the first of them on tick `on`. What is put in a
    /// watched cell is left there.
    pub fn depart(&self, on: u64) -> Vec<Kick> {
        let kick = |t: &Trigger| match t.kind {
            TriggerKind::Watched => {
                Kick { block: DOCK.to_string(), ..Kick::touch(t.pos, on + t.delay) }
            }
            TriggerKind::Pulse => Kick::pulse(t.pos, on + t.delay),
        };
        self.triggers.iter().map(kick).collect()
    }

    fn moved(&self, by: Cell) -> Self {
        let shift = |at: &Cell| std::array::from_fn(|i| at[i] + by[i]);
        Self {
            stops: self.stops.iter().map(shift).collect(),
            arrivals: self.arrivals.iter().map(shift).collect(),
            triggers: self
                .triggers
                .iter()
                .map(|t| Trigger { pos: shift(&t.pos), device: shift(&t.device), ..t.clone() })
                .collect(),
        }
    }
}

/// Two docks for one machine, flown and found to work.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DockPlan {
    /// The way out, as a `facing` name.
    pub direction: String,
    /// Blocks between the machine at one dock and at the other.
    pub distance: u32,
    /// Where the machine was handed in.
    pub home: Station,
    /// The far end.
    pub away: Station,
    /// Ticks from launch to rest at the far dock.
    pub ticks_out: u64,
    /// The proving flight: out, a short wait, and home. Every stroke it lists as
    /// refused was refused by a dock.
    pub round_trip: FlightReport,
}

impl DockPlan {
    /// The machine with the obsidian of both docks.
    pub fn build(&self, machine: &BlockMap) -> BlockMap {
        with_stops(machine, &self.home, &self.away)
    }

    /// Kicks for a round trip starting on tick `on`.
    pub fn round_trip_kicks(&self, on: u64) -> Vec<Kick> {
        there_and_back(&self.home, &self.away, on, self.ticks_out)
    }
}

/// Ticks between docking and departing in the proving flight.
const WAIT: u64 = 20;
/// Distance the search is done over. The machine is the same at every block of
/// the line, so there is no need to look for triggers over all of it.
const PROBE: u32 = 3;
/// Delays tried between two triggers: past the first piston's pulse, and up to
/// a full cycle of the usual engine.
const DELAYS: [u64; 3] = [8, 10, 12];
/// Generous time per block, for engines slower than the usual ten ticks.
const TICKS_PER_BLOCK: u64 = 24;

/// Find docks and triggers for `machine` to travel `distance` blocks along
/// `direction` and back, starting where it stands.
///
/// Errors with [`SlimestoneError::Unsolvable`] when nothing makes it go, or
/// nothing brings it back, as with a one-way engine.
pub fn dock_solver(
    machine: &BlockMap,
    direction: Dir,
    distance: u32,
) -> Result<DockPlan, SlimestoneError> {
    if !(1..=MAX_DOCK_DISTANCE).contains(&distance) {
        return Err(SlimestoneError::Unsolvable(format!(
            "docks must be 1 to {MAX_DOCK_DISTANCE} blocks apart, not {distance}"
        )));
    }
    let probe = distance.min(PROBE);
    let line = Line::new(machine, direction);
    let mut home = line.station(direction.opposite(), 0);
    let mut away = line.station(direction, probe as i32);

    for lane in lanes(machine)? {
        let lane = Lane { blocks: &lane, line: &line, probe };
        home.triggers.extend(lane.triggers(&home, &away, direction, [0; 3])?);
        let there = along(direction, probe as i32);
        away.triggers.extend(lane.triggers(&home, &away, direction.opposite(), there)?);
    }
    let start = |s: &mut Station| {
        let first = s.triggers.iter().map(|t| t.delay).min().unwrap_or(0);
        s.triggers.iter_mut().for_each(|t| t.delay -= first);
        s.triggers.sort_by_key(|t| (t.delay, t.pos));
    };
    start(&mut home);
    start(&mut away);

    prove(machine, direction, probe, &home, &away)?;
    for far in [false, true] {
        let all = if far { away.stops.clone() } else { home.stops.clone() };
        let kept = fewest(&all, &mut |stops| {
            let mut trial = (home.clone(), away.clone());
            if far { &mut trial.1 } else { &mut trial.0 }.stops = stops.to_vec();
            prove(machine, direction, probe, &trial.0, &trial.1).is_ok()
        });
        if far { &mut away } else { &mut home }.stops = kept;
    }

    let away = away.moved(along(direction, distance as i32 - probe as i32));
    let (ticks_out, round_trip) = prove(machine, direction, distance, &home, &away)?;
    Ok(DockPlan {
        direction: direction.name().to_string(),
        distance,
        home,
        away,
        ticks_out,
        round_trip,
    })
}

/// A subset of `all` that still `works`, with nothing in it that can be left out.
///
/// Leaves out half at a time, then halves of what it could not leave out.
fn fewest(all: &[Cell], works: &mut dyn FnMut(&[Cell]) -> bool) -> Vec<Cell> {
    let mut kept = all.to_vec();
    let mut open = vec![all.to_vec()];
    while let Some(part) = open.pop() {
        let rest: Vec<Cell> = kept.iter().copied().filter(|at| !part.contains(at)).collect();
        if rest.len() < kept.len() && works(&rest) {
            kept = rest;
        } else if part.len() > 1 {
            let (a, b) = part.split_at(part.len() / 2);
            open.extend([b.to_vec(), a.to_vec()]);
        }
    }
    kept
}

fn along(dir: Dir, blocks: i32) -> Cell {
    let (x, y, z) = dir.delta();
    [x * blocks, y * blocks, z * blocks]
}

fn plus(a: Cell, b: Cell) -> Cell {
    std::array::from_fn(|i| a[i] + b[i])
}

fn with_stops(machine: &BlockMap, home: &Station, away: &Station) -> BlockMap {
    let mut all = machine.clone();
    for at in home.stops.iter().chain(&away.stops) {
        all.set(*at, DOCK);
    }
    all
}

/// The machine's rows along its line of travel.
struct Line<'a> {
    machine: &'a BlockMap,
    axis: usize,
    /// Lowest and highest occupied coordinate of each row, by the row's
    /// position with its own axis zeroed.
    rows: BTreeMap<Cell, (i32, i32)>,
}

impl<'a> Line<'a> {
    fn new(machine: &'a BlockMap, direction: Dir) -> Self {
        let axis = usize::from(direction.axis());
        let mut rows = BTreeMap::new();
        for (at, _) in machine.iter() {
            let (lo, hi) = rows.entry(Self::row(at, axis)).or_insert((at[axis], at[axis]));
            *lo = at[axis].min(*lo);
            *hi = at[axis].max(*hi);
        }
        Self { machine, axis, rows }
    }

    fn row(mut at: Cell, axis: usize) -> Cell {
        at[axis] = 0;
        at
    }

    /// The end of the line towards `ahead`, with the machine moved `by` that way.
    fn station(&self, ahead: Dir, by: i32) -> Station {
        let forward = along(ahead, 1)[self.axis] > 0;
        let watched: BTreeSet<Cell> = self
            .machine
            .iter()
            .filter(|(_, d)| name(d) == "minecraft:observer")
            .filter_map(|(at, d)| Some(step(at, facing(d)?)))
            .collect();
        let mut out = Station::default();
        for (row, (lo, hi)) in &self.rows {
            let mut lead = *row;
            lead[self.axis] = if forward { *hi } else { *lo };
            let ahead_of = step(lead, ahead);
            out.arrivals.push(plus(lead, along(ahead, by)));
            // The cell an observer watches is where a trigger may have to go.
            if !watched.contains(&ahead_of) {
                out.stops.push(plus(ahead_of, along(ahead, by)));
            }
        }
        out
    }

    /// Whether a machine departing `ahead` leaves the cell at `at` alone: no
    /// block of it is behind the cell, to come through later.
    fn clear(&self, at: Cell, ahead: Dir) -> bool {
        let Some((lo, hi)) = self.rows.get(&Self::row(at, self.axis)) else { return true };
        if along(ahead, 1)[self.axis] > 0 {
            at[self.axis] < *lo
        } else {
            at[self.axis] > *hi
        }
    }
}

/// The blocks that work together, for each group with a piston. Groups that only
/// touch, as slime and honey lanes do, come apart here.
fn lanes(machine: &BlockMap) -> Result<Vec<BlockMap>, SlimestoneError> {
    let clusters = AdhesionReport::of(machine)?.clusters;
    let lanes: Vec<BlockMap> = clusters
        .iter()
        .filter(|c| !c.pistons.is_empty())
        .map(|c| c.blocks.iter().filter_map(|at| Some((*at, machine.get(*at)?))).collect())
        .collect();
    if lanes.is_empty() {
        return Err(SlimestoneError::Unsolvable("the machine has no piston".to_string()));
    }
    Ok(lanes)
}

struct Lane<'a> {
    blocks: &'a BlockMap,
    line: &'a Line<'a>,
    probe: u32,
}

impl Lane<'_> {
    /// What sends this lane off along `dir`, from where it stands moved by
    /// `offset`, to the other dock.
    fn triggers(
        &self,
        home: &Station,
        away: &Station,
        dir: Dir,
        offset: Cell,
    ) -> Result<Vec<Trigger>, SlimestoneError> {
        // A lane alone needs its own docks only, but the others do no harm.
        let docked = with_stops(&self.blocks.translated(offset), home, away);

        let candidates = self.candidates(dir, offset);
        let mut best: Option<(usize, Vec<Trigger>)> = None;
        let mut movers = Vec::new();
        for trigger in &candidates {
            let (arrived, moved, refused) = self.attempt(&docked, dir, vec![trigger.clone()])?;
            if arrived && best.as_ref().is_none_or(|(least, _)| refused < *least) {
                best = Some((refused, vec![trigger.clone()]));
            }
            if moved {
                movers.push(trigger);
            }
        }
        if best.is_none() {
            // One trigger to clear the way, a second to follow it. Which face of
            // the second piston is powered hardly ever matters, so one will do.
            let mut tried = BTreeSet::new();
            let seconds: Vec<&Trigger> =
                candidates.iter().filter(|t| tried.insert(t.device)).collect();
            for first in movers {
                for second in seconds.iter().filter(|t| t.device != first.device) {
                    for delay in DELAYS {
                        let pair = vec![first.clone(), Trigger { delay, ..(*second).clone() }];
                        let (arrived, _, refused) = self.attempt(&docked, dir, pair.clone())?;
                        if arrived && best.as_ref().is_none_or(|(least, _)| refused < *least) {
                            best = Some((refused, pair));
                        }
                    }
                }
            }
        }
        best.map(|(_, triggers)| triggers).ok_or_else(|| {
            SlimestoneError::Unsolvable(if offset == [0; 3] {
                format!("nothing sets the machine off {}", dir.name())
            } else {
                "nothing sends the machine back from the far dock".to_string()
            })
        })
    }

    /// Everywhere a fixed station can reach a piston or an observer.
    fn candidates(&self, dir: Dir, offset: Cell) -> Vec<Trigger> {
        let free = |at: Cell| self.line.machine.get(at).is_none() && self.line.clear(at, dir);
        let mut out = Vec::new();
        for (at, d) in self.blocks.iter() {
            let Some(front) = facing(d) else { continue };
            let found: Vec<(Cell, TriggerKind)> = match name(d) {
                "minecraft:observer" => vec![(step(at, front), TriggerKind::Watched)],
                "minecraft:piston" | "minecraft:sticky_piston" => ALL_DIRS
                    .into_iter()
                    .filter(|side| *side != front)
                    .map(|side| (step(at, side), TriggerKind::Pulse))
                    .collect(),
                _ => continue,
            };
            out.extend(found.into_iter().filter(|(pos, _)| free(*pos)).map(|(pos, kind)| {
                Trigger { pos: plus(pos, offset), kind, delay: 0, device: plus(at, offset) }
            }));
        }
        out
    }

    /// Whether the lane got to the other dock, whether it moved at all without
    /// coming apart, and how many strokes were refused.
    fn attempt(
        &self,
        docked: &BlockMap,
        dir: Dir,
        triggers: Vec<Trigger>,
    ) -> Result<(bool, bool, usize), SlimestoneError> {
        let station = Station { triggers, ..Station::default() };
        let ticks = 40 + u64::from(self.probe) * TICKS_PER_BLOCK;
        let config = FlightConfig { ticks, ..FlightConfig::kicked(station.depart(1)) };
        let report = analyze(docked, &config)?;
        let arrived = report.settled
            && report.left_behind.is_empty()
            && report.displacement == along(dir, self.probe as i32);
        Ok((arrived, report.first_motion.is_some(), report.jams.len()))
    }
}

/// Kicks out on tick `on` and home again once `ticks_out` have passed.
///
/// Whatever launched the machine is cleared while it is away, so that on its
/// return it is the stops that stop it.
fn there_and_back(home: &Station, away: &Station, on: u64, ticks_out: u64) -> Vec<Kick> {
    let recall = on + ticks_out + WAIT;
    let mut kicks = home.depart(on);
    for kick in &mut kicks {
        kick.off = kick.off.or(Some(recall - WAIT / 2));
    }
    kicks.extend(away.depart(recall));
    kicks
}

/// Fly the round trip, and say what went wrong if it was not a perfect one.
fn prove(
    machine: &BlockMap,
    direction: Dir,
    distance: u32,
    home: &Station,
    away: &Station,
) -> Result<(u64, FlightReport), SlimestoneError> {
    let failed = |leg: &str, r: &FlightReport| {
        SlimestoneError::Unsolvable(format!(
            "the {leg} ended {:?} at {:?} with {} blocks left behind",
            r.verdict,
            r.displacement,
            r.left_behind.len()
        ))
    };
    let blocks = with_stops(machine, home, away);
    let leg = 40 + u64::from(distance) * TICKS_PER_BLOCK;
    let there = along(direction, distance as i32);
    let config = FlightConfig { ticks: leg, ..FlightConfig::kicked(home.depart(1)) };
    let out = analyze(&blocks, &config)?;
    if !(out.settled && out.left_behind.is_empty() && out.displacement == there) {
        return Err(failed("flight out", &out));
    }

    let kicks = there_and_back(home, away, 1, out.ticks);
    let config = FlightConfig { ticks: 2 * leg + WAIT, ..FlightConfig::kicked(kicks) };
    let trip = analyze(&blocks, &config)?;
    if !(trip.settled && trip.left_behind.is_empty() && trip.verdict == Verdict::Returning) {
        return Err(failed("flight home", &trip));
    }
    // A docked piston is refused; that is what a dock is. A piston refused
    // anywhere between the two has a fault.
    if let Some(jam) =
        trip.jams.iter().find(|j| j.pos != j.piston && j.pos != plus(j.piston, there))
    {
        return Err(SlimestoneError::Unsolvable(format!(
            "the piston from {:?} jams on the way, at {:?}",
            jam.piston, jam.pos
        )));
    }
    Ok((out.ticks, trip))
}

#[cfg(test)]
mod tests {
    use super::super::modules::{
        dual_lane_engine, elevator, one_way_engine, two_way_engine, Material,
    };
    use super::super::push_preview::PushFailure;
    use super::*;

    /// No cell of a station may ever be crossed by the machine.
    fn assert_stations_stand_clear(machine: &BlockMap, plan: &DockPlan, dir: Dir) {
        let fixed: BTreeSet<Cell> = [&plan.home, &plan.away]
            .into_iter()
            .flat_map(|s| s.stops.iter().copied().chain(s.triggers.iter().map(|t| t.pos)))
            .collect();
        for far in 0..=plan.distance as i32 {
            for (at, _) in machine.iter() {
                assert!(!fixed.contains(&plus(at, along(dir, far))), "{at:?} + {far}");
            }
        }
        // And an arrival cell is empty for all but the last block of the way.
        for (station, at_dock) in [(&plan.home, 0), (&plan.away, plan.distance as i32)] {
            assert!(!station.arrivals.is_empty());
            for cell in &station.arrivals {
                let visits: Vec<i32> = (0..=plan.distance as i32)
                    .filter(|far| {
                        let back = along(dir.opposite(), *far);
                        machine.get(plus(*cell, back)).is_some()
                    })
                    .collect();
                assert_eq!(visits, [at_dock], "{cell:?}");
            }
        }
    }

    #[test]
    fn docks_a_two_way_engine_along_every_direction() {
        for dir in ALL_DIRS {
            for material in Material::ALL {
                let m = two_way_engine(dir, material);
                let plan = dock_solver(&m.blocks, dir, 7).unwrap();
                assert_eq!(plan.round_trip.verdict, Verdict::Returning);
                assert_eq!((plan.home.stops.len(), plan.away.stops.len()), (1, 1), "{plan:#?}");
                assert_eq!((plan.home.triggers.len(), plan.away.triggers.len()), (1, 1));
                assert_stations_stand_clear(&m.blocks, &plan, dir);
                let refused = &plan.round_trip.jams;
                assert!(refused.iter().all(|j| j.reason == PushFailure::ImmovableBlock));
            }
        }
    }

    #[test]
    fn the_plan_can_be_flown_from_its_own_coordinates() {
        let m = elevator(Dir::Up, Material::Honey);
        let plan = dock_solver(&m.blocks, Dir::Up, 20).unwrap();
        assert_eq!((plan.direction.as_str(), plan.distance), ("up", 20));
        let kicks = plan.round_trip_kicks(5);
        let ticks = 3 * plan.ticks_out;
        let config = FlightConfig { ticks, ..FlightConfig::kicked(kicks) };
        let report = analyze(&plan.build(&m.blocks), &config).unwrap();
        assert_eq!(report.verdict, Verdict::Returning, "{report:#?}");
        let top = report.trajectory.iter().map(|p| p.min[1]).max();
        assert_eq!(top, Some(20));
    }

    /// Flown "backwards", the same engine needs its other observer.
    #[test]
    fn the_far_end_may_be_behind_the_machine() {
        let m = two_way_engine(Dir::East, Material::Slime);
        let plan = dock_solver(&m.blocks, Dir::West, 4).unwrap();
        assert_eq!(plan.away.stops.len(), 1);
        assert!(plan.away.stops[0][0] < -4);
        assert_stations_stand_clear(&m.blocks, &plan, Dir::West);
    }

    #[test]
    fn a_machine_that_cannot_return_is_refused() {
        for map in [
            one_way_engine(Dir::East, Material::Slime).blocks,
            dual_lane_engine(Dir::East, Material::Slime).blocks,
        ] {
            let Err(SlimestoneError::Unsolvable(why)) = dock_solver(&map, Dir::East, 5) else {
                panic!("a one-way engine came back");
            };
            assert!(why.contains("back"), "{why}");
        }
    }

    #[test]
    fn nonsense_is_refused_with_a_reason() {
        let engine = two_way_engine(Dir::East, Material::Slime).blocks;
        for distance in [0, MAX_DOCK_DISTANCE + 1] {
            assert!(dock_solver(&engine, Dir::East, distance).is_err());
        }
        // It only flies east and west.
        assert!(dock_solver(&engine, Dir::Up, 5).is_err());
        let rock: BlockMap = [([0; 3], "slime_block")].into_iter().collect();
        assert!(dock_solver(&rock, Dir::East, 5).is_err());
        assert!(dock_solver(&BlockMap::new(), Dir::East, 5).is_err());
    }
}
