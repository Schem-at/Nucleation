//! Hand it a schematic, get back the machines in it and what is wrong with them.
//!
//! [`analyze_schematic`] takes the blocks of any build, with its docks, wiring and
//! scenery, and needs no hint of where the flying machine is. It reads the build as
//! it stands and runs nothing; [`kinematics`](super::kinematics) flies it.
//!
//! This crate sits below the one that reads files, so the blocks come in as
//! `(position, block state)` pairs. From a `nucleation::UniversalSchematic`:
//!
//! ```text
//! let blocks = schematic.iter_blocks().map(|(p, b)| ([p.x, p.y, p.z], b.to_string()));
//! let audit = mc_lab::slimestone::analyze_schematic(blocks)?;
//! ```
//!
//! ```
//! use mc_lab::slimestone::{analyze_schematic, FindingKind, SlimeIr};
//!
//! // A sticky piston with thirteen blocks of slime to push.
//! let build = SlimeIr::parse(">S S S S S S S S S S S S S S").unwrap().to_blocks().unwrap();
//! let audit = analyze_schematic(&build).unwrap();
//! assert_eq!(audit.pistons[0].ratio(), "13/12");
//! assert_eq!(audit.findings[0].kind, FindingKind::Overloaded);
//! assert!(!audit.is_sound());
//! ```
//!
//! # A docked machine is not a jammed one
//!
//! Previewing each piston where it stands condemns machines that fly. A ship at its
//! dock has obsidian in front of one piston, and another piston's pull looks far too
//! heavy until the segment ahead of it has moved off. So each machine is lifted out
//! of its surroundings first, and its pistons take turns, as in
//! [`optimize_adhesion`](super::optimize_adhesion()). The loads in a [`PistonAudit`]
//! are what each stroke moves then. The build as it stands only decides whether a
//! piston is [`Held`](PistonState::Held), and by what.
//!
//! # What it cannot tell
//!
//! A clean audit is a statement about weight and glue. Whether the observers fire in
//! the right order is a question for
//! [`kinematics::analyze`](super::kinematics::analyze()).
//!
//! And it speaks of the position the file was saved in. A piston door may have
//! pistons that are too weak for the door as it stands and are only ever fired once
//! it has moved. Those are reported: the stroke could not be made from here.

use std::collections::{BTreeMap, BTreeSet};

use mc_tick::{
    intern_companions, register_all, BehaviourTable, Dir, StateRegistry, ALL_DIRS, MAX_PUSH_DEPTH,
};
use serde::{Deserialize, Serialize};

use super::adhesion::{AdhesionReport, Boundary, BoundaryKind, Island, IslandKind, PistonLink};
use super::blocks::{facing, intern, name, pos, step, BlockMap, Cell, Grid};
use super::optimizer::{optimize_adhesion, strokes_as_built};
use super::push_preview::{PushBlocker, PushFailure, PushPreview};
use super::SlimestoneError;

/// Pistons times blocks of the largest machine a recolouring is searched for. The
/// search tries thousands of colourings and weighs every piston in each.
const MAX_SEARCH: usize = 1_000;

/// How many blocks of each kind the schematic has.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockCensus {
    /// Slime blocks.
    pub slime: usize,
    /// Honey blocks.
    pub honey: usize,
    /// Glazed terracotta, which nothing sticks to.
    pub glazed_terracotta: usize,
    /// Blocks no piston can move.
    pub immovable: usize,
    /// Plain pistons.
    pub pistons: usize,
    /// Sticky pistons.
    pub sticky_pistons: usize,
    /// Observers.
    pub observers: usize,
    /// Everything else.
    pub other: usize,
}

/// How a piston is placed to do its work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PistonState {
    /// It has nothing to move.
    Idle,
    /// Its load is within the limit and it could fire now.
    Ready,
    /// Its load is within the limit, but a dock or another part is in its way now.
    /// Normal in a machine at rest.
    Held,
    /// A stroke needs more than twelve blocks moved.
    Overloaded,
    /// Its load reaches round to the piston itself.
    SelfBlocked,
    /// Something in its own machine that cannot move is in its way.
    Blocked,
}

/// One piston and what its strokes carry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PistonAudit {
    /// The piston base.
    pub pos: Cell,
    /// The way it faces.
    pub facing: String,
    /// Whether it pulls.
    pub sticky: bool,
    /// Whether it stands extended.
    pub extended: bool,
    /// Index in [`SlimestoneAudit::machines`], or `None` for a piston that no slime
    /// or honey is joined to.
    pub machine: Option<usize>,
    /// Blocks its extension moves.
    pub push: usize,
    /// Blocks its retraction moves.
    pub pull: usize,
    /// The larger of the two.
    pub load: usize,
    /// Always twelve; here so a report reads on its own.
    pub limit: usize,
    /// Whether another part has to move before it can.
    pub waits: bool,
    /// How it is placed.
    pub state: PistonState,
    /// What refuses its next stroke in the build as it stands.
    pub blocker: Option<PushBlocker>,
}

impl PistonAudit {
    /// The load against the limit, as `"7/12"`.
    pub fn ratio(&self) -> String {
        format!("{}/{}", self.load, self.limit)
    }

    /// Whether it cannot make its strokes, even with the docks gone and every other
    /// part out of the way.
    pub fn is_stuck(&self) -> bool {
        use PistonState::{Blocked, Overloaded, SelfBlocked};
        matches!(self.state, Overloaded | SelfBlocked | Blocked)
    }
}

/// Slime and honey with the pistons that move them, lifted out of the build.
///
/// Parts that touch are one machine even where nothing joins them: two lanes of a
/// ship fly together.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    /// Index in [`SlimestoneAudit::machines`].
    pub id: usize,
    /// Its islands, as indices in [`SlimestoneAudit::islands`].
    pub islands: Vec<usize>,
    /// Its pistons.
    pub pistons: Vec<Cell>,
    /// Every block of it.
    pub blocks: Vec<Cell>,
    /// Lowest corner.
    pub min: Cell,
    /// Highest corner.
    pub max: Cell,
    /// Blocks per cell of its bounding box, from 0 to 1.
    pub compactness: f64,
    /// Mean load of the pistons that move something, as a share of the limit.
    /// 1 is every stroke at twelve.
    pub utilization: f64,
    /// The heaviest stroke.
    pub peak_load: usize,
    /// Payload its heaviest stroke still has room for. Zero when overloaded.
    pub spare: usize,
    /// Faces inside it where slime meets honey without sticking.
    pub separators: usize,
}

/// A block no piston can move, beside a machine or in the way of its pistons.
///
/// Docks and stops, and the obsidian that signals are passed through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dock {
    /// Where it stands.
    pub pos: Cell,
    /// Its block state.
    pub block: String,
    /// The machines it touches or holds.
    pub machines: Vec<usize>,
    /// The pistons whose next stroke it refuses.
    pub holds: Vec<Cell>,
}

/// How much a finding matters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// A stroke that cannot be made from where the build stands, whichever part
    /// moves first.
    Error,
    /// Worth a look; it may be meant.
    Warning,
}

/// What is wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// A piston has more than twelve blocks to move.
    Overloaded,
    /// A piston's load reaches round to the piston.
    SelfBlocked,
    /// A piston faces something that cannot move.
    Blocked,
    /// No piston of a machine can make its next stroke where it stands.
    Stuck,
    /// Turning some slime to honey, or honey to slime, frees the stuck pistons. Only
    /// looked for while a machine's pistons times its blocks stay under a thousand (a
    /// ship of 72 blocks and six pistons is at 432). Past that the search is slow:
    /// call [`optimize_adhesion`] yourself.
    MissingSeparator,
    /// No piston moves this island.
    Undriven,
}

/// One block to swap between slime and honey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recolor {
    /// Where.
    pub pos: Cell,
    /// What it should become.
    pub to: IslandKind,
}

/// One thing wrong with the build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// How much it matters.
    pub severity: Severity,
    /// What it is.
    pub kind: FindingKind,
    /// The piston or block it is about.
    pub pos: Cell,
    /// The same in words.
    pub message: String,
    /// The swaps that mend it. Only for [`FindingKind::MissingSeparator`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recolor: Vec<Recolor>,
}

/// The structure of a schematic and what is wrong with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlimestoneAudit {
    /// Blocks in the schematic, air left out.
    pub blocks: usize,
    /// Its extent along x, y and z.
    pub size: [u32; 3],
    /// What it is made of.
    pub census: BlockCensus,
    /// Blobs of slime or honey and what each carries, in position order.
    pub islands: Vec<Island>,
    /// Faces where slime meets honey, or either meets glazed terracotta.
    pub separators: Vec<Boundary>,
    /// Immovable blocks beside the machines.
    pub docks: Vec<Dock>,
    /// The machines, in position order.
    pub machines: Vec<Machine>,
    /// Every piston, in position order.
    pub pistons: Vec<PistonAudit>,
    /// What is wrong, errors first.
    pub findings: Vec<Finding>,
    /// Block states the simulator has no behaviour for. They are taken to be plain
    /// blocks a piston can move, so check them by hand.
    pub unknown: Vec<String>,
}

impl SlimestoneAudit {
    /// Whether nothing in it is an error.
    pub fn is_sound(&self) -> bool {
        self.findings.iter().all(|f| f.severity != Severity::Error)
    }
}

/// Audit a schematic, given as positions and block states. Air may be included.
///
/// Takes a `&BlockMap` too. An empty schematic, or one without pistons, gives an
/// audit with no machines and no findings. Errors only on a block state that cannot
/// be read.
pub fn analyze_schematic<S: AsRef<str>>(
    blocks: impl IntoIterator<Item = (Cell, S)>,
) -> Result<SlimestoneAudit, SlimestoneError> {
    let blocks: BlockMap = blocks.into_iter().collect();
    let grid = Grid::new(&blocks)?;
    let report = AdhesionReport::of(&blocks)?;
    let links: BTreeMap<Cell, &PistonLink> =
        report.clusters.iter().flat_map(|c| &c.pistons).map(|l| (l.pos, l)).collect();

    let mut findings = Vec::new();
    let mut pistons: BTreeMap<Cell, PistonAudit> = BTreeMap::new();
    let mut machines = Vec::new();
    for (id, part) in parts(&blocks, &grid, &report).into_iter().enumerate() {
        let lifted: BlockMap =
            part.cells.iter().filter_map(|at| Some((*at, blocks.get(*at)?))).collect();
        let audits = weigh(id, &part, &lifted, &links)?;
        findings.extend(audits.iter().filter_map(complaint));
        findings.extend(stuck(&audits));
        findings.extend(missing_separator(&lifted, &audits));
        findings.extend(undriven(&part, &lifted, &report)?);
        machines.push(machine(id, part, &audits, &report));
        pistons.extend(audits.into_iter().map(|p| (p.pos, p)));
    }
    for (at, link) in &links {
        pistons.entry(*at).or_insert_with(|| {
            let alone = in_place(link);
            findings.extend(complaint(&alone));
            alone
        });
    }
    findings.sort_by_key(|f| (f.severity, f.pos));

    let pistons: Vec<PistonAudit> = pistons.into_values().collect();
    let size = blocks.bounds().map_or([0; 3], |(lo, hi)| extent(lo, hi));
    Ok(SlimestoneAudit {
        blocks: blocks.len(),
        size,
        census: census(&blocks, &grid),
        docks: docks(&report, &machines, &pistons),
        islands: report.islands,
        separators: report.boundaries,
        machines,
        pistons,
        findings,
        unknown: unknown(&blocks)?,
    })
}

/// The extent of a box. A schematic may span most of a world, hence unsigned.
fn extent(lo: Cell, hi: Cell) -> [u32; 3] {
    std::array::from_fn(|i| hi[i].abs_diff(lo[i]).saturating_add(1))
}

/// To three places, which is as much as a ratio of block counts means and what
/// survives JSON unchanged.
fn rounded(ratio: f64) -> f64 {
    (ratio * 1000.0).round() / 1000.0
}

fn census(blocks: &BlockMap, grid: &Grid) -> BlockCensus {
    let mut n = BlockCensus::default();
    for (at, d) in blocks.iter() {
        let count = match name(d) {
            "minecraft:slime_block" => &mut n.slime,
            "minecraft:honey_block" => &mut n.honey,
            "minecraft:piston" => &mut n.pistons,
            "minecraft:sticky_piston" => &mut n.sticky_pistons,
            "minecraft:observer" => &mut n.observers,
            _ if grid.traits_at(pos(at)).push_only => &mut n.glazed_terracotta,
            _ if !grid.traits_at(pos(at)).movable => &mut n.immovable,
            _ => &mut n.other,
        };
        *count += 1;
    }
    n
}

fn unknown(blocks: &BlockMap) -> Result<Vec<String>, SlimestoneError> {
    let mut registry = StateRegistry::new();
    let mut table = BehaviourTable::new();
    let states: BTreeSet<&str> = blocks.iter().map(|(_, d)| d).collect();
    let states: Vec<_> = states
        .into_iter()
        .map(|d| Ok((d, intern(&mut registry, d)?)))
        .collect::<Result<_, SlimestoneError>>()?;
    // A block is only given its behaviour once the states it turns into are known.
    intern_companions(&mut registry);
    register_all(&mut registry, &mut table);
    states.iter().for_each(|(_, state)| table.note_unknown(*state));
    let missing: BTreeSet<_> = table.unknown().collect();
    Ok(states.into_iter().filter(|(_, s)| missing.contains(s)).map(|(d, _)| d.into()).collect())
}

/// The cells of one machine, before anything is weighed.
struct Part {
    islands: BTreeSet<usize>,
    pistons: BTreeSet<Cell>,
    cells: BTreeSet<Cell>,
}

/// Every group of islands and pistons, with groups that touch taken together.
fn parts(blocks: &BlockMap, grid: &Grid, report: &AdhesionReport) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let working = report.clusters.iter().filter(|c| !c.islands.is_empty() && !c.pistons.is_empty());
    for cluster in working {
        let mut cells = BTreeSet::new();
        for island in cluster.islands.iter().map(|id| &report.islands[*id]) {
            cells.extend(island.core.iter().chain(&island.passengers));
        }
        for link in &cluster.pistons {
            cells.insert(link.pos);
            if let Some(dir) = facing_of(blocks, link.pos).filter(|_| link.strokes.extended) {
                cells.insert(step(link.pos, dir));
            }
            // Payload that is shoved along without being stuck to anything. What a
            // pull would pick up is left out: that is read one step out from here,
            // where the machine may be stuck to the ground it stands on.
            cells.extend(link.strokes.push.iter().flat_map(|p| &p.pushed));
        }
        let mut part = Part {
            islands: cluster.islands.iter().copied().collect(),
            pistons: cluster.pistons.iter().map(|l| l.pos).collect(),
            cells,
        };
        let beside: BTreeSet<Cell> =
            part.cells.iter().flat_map(|at| ALL_DIRS.map(|dir| step(*at, dir))).collect();
        let (touching, apart) = parts
            .into_iter()
            .partition::<Vec<_>, _>(|p| !p.cells.is_disjoint(&beside) || !p.cells.is_disjoint(&part.cells));
        for other in touching {
            part.islands.extend(other.islands);
            part.pistons.extend(other.pistons);
            part.cells.extend(other.cells);
        }
        parts = apart;
        parts.push(part);
    }
    for part in &mut parts {
        catch_glazed(blocks, grid, part);
    }
    parts.sort_by_key(|p| p.cells.first().copied());
    parts
}

/// Glazed terracotta sticks to nothing, so it only comes along where the machine has
/// a block both before and behind it on a line one of the pistons works along.
fn catch_glazed(blocks: &BlockMap, grid: &Grid, part: &mut Part) {
    let lines: BTreeSet<Cell> = part
        .pistons
        .iter()
        .filter_map(|at| {
            let (x, y, z) = facing_of(blocks, *at)?.delta();
            Some([x.abs(), y.abs(), z.abs()])
        })
        .collect();
    let mut caught = Vec::new();
    for at in &part.cells {
        for line in &lines {
            let next = |n: i32| std::array::from_fn(|i| at[i] + n * line[i]);
            let run: Vec<Cell> =
                (1..).map(next).take_while(|c| grid.traits_at(pos(*c)).push_only).collect();
            if part.cells.contains(&next(run.len() as i32 + 1)) {
                caught.extend(run);
            }
        }
    }
    part.cells.extend(caught);
}

fn facing_of(blocks: &BlockMap, at: Cell) -> Option<Dir> {
    facing(blocks.get(at)?)
}

/// The stroke a piston makes next. `None` for a plain piston that stands extended,
/// which has only its head to take back.
fn next_stroke(link: &PistonLink) -> Option<&PushPreview> {
    if link.strokes.extended {
        link.strokes.pull.as_ref()
    } else {
        link.strokes.push.as_ref()
    }
}

fn state_of(refusal: PushFailure) -> PistonState {
    match refusal {
        PushFailure::PushLimitExceeded => PistonState::Overloaded,
        PushFailure::SelfBlocked => PistonState::SelfBlocked,
        PushFailure::ImmovableBlock => PistonState::Blocked,
        // Pistons and blocks in motion get out of the way again.
        PushFailure::ExtendedPiston | PushFailure::BlockInMotion => PistonState::Held,
    }
}

fn audit_of(link: &PistonLink, machine: Option<usize>) -> PistonAudit {
    PistonAudit {
        pos: link.pos,
        facing: link.strokes.facing.clone(),
        sticky: link.strokes.sticky,
        extended: link.strokes.extended,
        machine,
        push: 0,
        pull: 0,
        load: 0,
        limit: MAX_PUSH_DEPTH,
        waits: false,
        state: PistonState::Idle,
        blocker: next_stroke(link).and_then(|s| s.blocker.clone()),
    }
}

/// The pistons of one machine, weighed with nothing but the machine around them.
fn weigh(
    id: usize,
    part: &Part,
    lifted: &BlockMap,
    links: &BTreeMap<Cell, &PistonLink>,
) -> Result<Vec<PistonAudit>, SlimestoneError> {
    let (strokes, refused) = strokes_as_built(lifted)?;
    let mut audits: Vec<PistonAudit> = part
        .pistons
        .iter()
        .map(|at| {
            let mut p = audit_of(links[at], Some(id));
            let made = strokes.iter().find(|s| s.piston == *at);
            if let Some(made) = made {
                (p.push, p.pull, p.waits) = (made.push, made.pull, made.waits);
            }
            if let Some((_, load, why)) = refused.iter().find(|r| r.0 == *at) {
                // A stroke that was made is followed by the pull that was not.
                if p.extended || made.is_some() {
                    p.pull = *load;
                } else {
                    p.push = *load;
                }
                p.state = state_of(*why);
            } else if p.blocker.is_some() {
                p.state = PistonState::Held;
            } else if p.push.max(p.pull) > 0 {
                p.state = PistonState::Ready;
            }
            p.load = p.push.max(p.pull);
            p
        })
        .collect();
    // With no piston free to start, one held only by the weight around it is
    // overloaded after all: that weight is its payload, or the ground.
    if audits.iter().all(|p| p.blocker.is_some()) {
        for p in audits.iter_mut().filter(|p| p.state == PistonState::Held) {
            let stroke = next_stroke(links[&p.pos]);
            let over = stroke.filter(|s| s.load > MAX_PUSH_DEPTH);
            if let Some(over) = over {
                *(if p.extended { &mut p.pull } else { &mut p.push }) = over.load;
                p.load = p.push.max(p.pull);
                p.state = PistonState::Overloaded;
            }
        }
    }
    Ok(audits)
}

/// A piston with no slime or honey about it, weighed where it stands.
fn in_place(link: &PistonLink) -> PistonAudit {
    let mut p = audit_of(link, None);
    let load = |s: &Option<PushPreview>| s.as_ref().map_or(0, |s| s.load);
    (p.push, p.pull) = (load(&link.strokes.push), load(&link.strokes.pull));
    p.load = p.push.max(p.pull);
    let refusal = [&link.strokes.push, &link.strokes.pull]
        .into_iter()
        .flatten()
        .find_map(|s| s.blocker.as_ref());
    p.state = match refusal {
        Some(blocker) => state_of(blocker.reason),
        None if p.load > 0 => PistonState::Ready,
        None => PistonState::Idle,
    };
    p
}

fn machine(id: usize, part: Part, audits: &[PistonAudit], report: &AdhesionReport) -> Machine {
    let bounds: BlockMap = part.cells.iter().map(|at| (*at, "minecraft:stone")).collect();
    let (min, max) = bounds.bounds().expect("a machine has a piston");
    let volume: f64 = extent(min, max).map(f64::from).iter().product();
    let loads: Vec<usize> = audits.iter().map(|p| p.load).filter(|load| *load > 0).collect();
    let peak_load = loads.iter().copied().max().unwrap_or(0);
    let most = (loads.len() * MAX_PUSH_DEPTH).max(1);
    Machine {
        id,
        islands: part.islands.into_iter().collect(),
        pistons: part.pistons.into_iter().collect(),
        min,
        max,
        compactness: rounded(part.cells.len() as f64 / volume),
        utilization: rounded(loads.iter().sum::<usize>() as f64 / most as f64),
        peak_load,
        spare: MAX_PUSH_DEPTH.saturating_sub(peak_load),
        separators: report
            .boundaries
            .iter()
            .filter(|b| b.kind == BoundaryKind::SlimeHoney)
            .filter(|b| part.cells.contains(&b.sticky) && part.cells.contains(&b.other))
            .count(),
        blocks: part.cells.into_iter().collect(),
    }
}

fn docks(report: &AdhesionReport, machines: &[Machine], pistons: &[PistonAudit]) -> Vec<Dock> {
    let mut near: BTreeMap<Cell, BTreeSet<usize>> = BTreeMap::new();
    for machine in machines {
        for at in &machine.blocks {
            for next in ALL_DIRS.map(|dir| step(*at, dir)) {
                near.entry(next).or_default().insert(machine.id);
            }
        }
        // The head of its own extended piston is no dock.
        for at in &machine.blocks {
            near.remove(at);
        }
    }
    let mut holds: BTreeMap<Cell, Vec<Cell>> = BTreeMap::new();
    for piston in pistons {
        let (Some(id), Some(blocker)) = (piston.machine, &piston.blocker) else { continue };
        if !machines[id].blocks.contains(&blocker.pos) {
            holds.entry(blocker.pos).or_default().push(piston.pos);
            near.entry(blocker.pos).or_default().insert(id);
        }
    }
    report
        .anchors
        .iter()
        .filter_map(|anchor| {
            Some(Dock {
                pos: anchor.pos,
                block: anchor.block.clone(),
                machines: near.get(&anchor.pos)?.iter().copied().collect(),
                holds: holds.remove(&anchor.pos).unwrap_or_default(),
            })
        })
        .collect()
}

// Findings.

fn finding(severity: Severity, kind: FindingKind, pos: Cell, message: String) -> Finding {
    Finding { severity, kind, pos, message, recolor: Vec::new() }
}

/// What is wrong with one piston, if anything is.
fn complaint(p: &PistonAudit) -> Option<Finding> {
    let at = p.pos;
    let (kind, message) = match p.state {
        PistonState::Idle | PistonState::Ready | PistonState::Held => return None,
        PistonState::Overloaded => (
            FindingKind::Overloaded,
            format!("the piston at {at:?} has to move {} blocks, over the limit of {}", p.load, p.limit),
        ),
        PistonState::SelfBlocked => (
            FindingKind::SelfBlocked,
            format!("what the piston at {at:?} moves reaches round to the piston itself"),
        ),
        PistonState::Blocked => {
            let by = p.blocker.as_ref().map_or_else(
                || "something that cannot move".to_string(),
                |b| format!("{} at {:?}, which cannot move", name(&b.block), b.pos),
            );
            (FindingKind::Blocked, format!("the piston at {at:?} is stopped by {by}"))
        }
    };
    // A lone piston against a wall may be there for its head.
    let meant = p.state == PistonState::Blocked && p.machine.is_none();
    let severity = if meant { Severity::Warning } else { Severity::Error };
    Some(finding(severity, kind, at, message))
}

/// Every piston could work, and every one of them is held.
fn stuck(audits: &[PistonAudit]) -> Option<Finding> {
    let first = audits.first()?;
    audits.iter().all(|p| p.state == PistonState::Held).then(|| {
        finding(
            Severity::Error,
            FindingKind::Stuck,
            first.pos,
            format!(
                "nothing can set off the machine of the piston at {:?}: something is in the way of every piston it has",
                first.pos
            ),
        )
    })
}

/// The swaps between slime and honey that would free the machine's pistons.
fn missing_separator(lifted: &BlockMap, audits: &[PistonAudit]) -> Option<Finding> {
    let worst = audits
        .iter()
        .filter(|p| matches!(p.state, PistonState::Overloaded | PistonState::SelfBlocked))
        .max_by_key(|p| p.load)?;
    if audits.len().saturating_mul(lifted.len()) > MAX_SEARCH {
        return None;
    }
    let plan = optimize_adhesion(lifted).ok().filter(|plan| !plan.recolored.is_empty())?;
    let recolor: Vec<Recolor> = plan
        .recolored
        .iter()
        .map(|at| {
            let honey = plan.blocks.get(*at) == Some("minecraft:honey_block");
            Recolor { pos: *at, to: if honey { IslandKind::Honey } else { IslandKind::Slime } }
        })
        .collect();
    let message = format!(
        "swapping {} blocks between slime and honey parts what is stuck together: the heaviest stroke is then {} of {MAX_PUSH_DEPTH}",
        recolor.len(),
        plan.load_after
    );
    let found = finding(Severity::Error, FindingKind::MissingSeparator, worst.pos, message);
    Some(Finding { recolor, ..found })
}

fn undriven(
    part: &Part,
    lifted: &BlockMap,
    report: &AdhesionReport,
) -> Result<Vec<Finding>, SlimestoneError> {
    // Away from the dock, so that a stroke the dock refuses still counts.
    let alone = AdhesionReport::of(lifted)?;
    let driven: BTreeSet<Cell> = alone
        .clusters
        .iter()
        .flat_map(|c| &c.pistons)
        .flat_map(|link| &link.drives)
        .filter_map(|id| alone.islands[*id].core.first().copied())
        .collect();
    Ok(part
        .islands
        .iter()
        .map(|id| &report.islands[*id])
        .filter(|island| !driven.contains(&island.core[0]))
        .map(|island| {
            finding(
                Severity::Warning,
                FindingKind::Undriven,
                island.core[0],
                format!("no piston moves the {} blocks held at {:?}", island.size, island.core[0]),
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::super::ir::SlimeIr;
    use super::super::modules::all_modules;
    use super::*;

    fn audit(text: &str) -> SlimestoneAudit {
        analyze_schematic(&SlimeIr::parse(text).unwrap().to_blocks().unwrap()).unwrap()
    }

    fn kinds(a: &SlimestoneAudit) -> Vec<FindingKind> {
        a.findings.iter().map(|f| f.kind).collect()
    }

    #[test]
    fn nothing_and_scenery_have_no_machines() {
        let none = analyze_schematic(&BlockMap::new()).unwrap();
        assert_eq!((none.blocks, none.size, none.is_sound()), (0, [0; 3], true));
        let wall = audit("C C\nS #");
        assert_eq!((wall.blocks, wall.islands.len()), (4, 1));
        assert!(wall.machines.is_empty() && wall.pistons.is_empty() && wall.is_sound());
    }

    #[test]
    fn the_census_counts_every_block_once() {
        let a = audit("S H G # >P >S >O C C");
        let n = &a.census;
        assert_eq!((n.slime, n.honey, n.glazed_terracotta, n.immovable), (1, 1, 1, 1));
        assert_eq!((n.pistons, n.sticky_pistons, n.observers, n.other), (1, 1, 1, 2));
        assert_eq!(a.blocks, 9);
    }

    #[test]
    fn every_module_known_to_fly_is_sound() {
        for module in all_modules() {
            let a = analyze_schematic(&module.blocks).unwrap();
            assert!(a.findings.is_empty(), "{:?}: {:#?}", module.kind, a.findings);
            assert!(a.unknown.is_empty());
            assert!(!a.machines.is_empty(), "{:?}", module.kind);
            assert!(a.pistons.iter().all(|p| p.load <= p.limit));
        }
    }

    #[test]
    fn twelve_is_ready_and_thirteen_is_overloaded() {
        let row = |n: usize| audit(&format!(">P{}", " C".repeat(n)));
        let ok = row(12);
        assert_eq!((ok.pistons[0].state, ok.pistons[0].ratio()), (PistonState::Ready, "12/12".into()));
        assert!(ok.is_sound());
        let over = row(13);
        assert_eq!((over.pistons[0].state, over.pistons[0].push), (PistonState::Overloaded, 13));
        // Colour cannot help a row of concrete, and the audit does not say it can.
        assert_eq!(kinds(&over), [FindingKind::Overloaded]);
        assert_eq!(over.pistons[0].machine, None);
    }

    #[test]
    fn loose_payload_counts_once_nothing_else_can_move() {
        let a = audit(&format!(">P S{}", " C".repeat(13)));
        assert_eq!((a.pistons[0].state, a.pistons[0].load), (PistonState::Overloaded, 14));
        assert_eq!(a.pistons[0].machine, Some(0));
        assert!(!a.is_sound());
    }

    /// The recolouring it proposes is applied, and the result audits clean.
    #[test]
    fn a_missing_separator_is_named_and_mends_it() {
        // Two arms of slime side by side, each pushed by a piston of its own.
        let row = format!(">S{}", " S".repeat(8));
        let mut build = SlimeIr::parse(&format!("{row}\n{row}")).unwrap().to_blocks().unwrap();
        let a = analyze_schematic(&build).unwrap();
        assert!(a.pistons.iter().all(|p| p.state == PistonState::Overloaded), "{:#?}", a.pistons);
        let fix = a.findings.iter().find(|f| f.kind == FindingKind::MissingSeparator).unwrap();
        assert!(!fix.recolor.is_empty());
        for swap in &fix.recolor {
            assert_eq!(swap.to, IslandKind::Honey);
            build.set(swap.pos, "honey_block");
        }
        let mended = analyze_schematic(&build).unwrap();
        assert!(mended.findings.is_empty(), "{:#?}", mended.findings);
        assert!(mended.machines[0].separators > 0);
    }

    #[test]
    fn a_load_that_reaches_round_to_its_piston_is_self_blocked() {
        // Slime in front of the piston, over the top, and down behind it: pushing
        // drags the block behind into the piston's back.
        let a = audit("slime/1 front @0,0,0\nS S S\nS >P S");
        assert_eq!(a.pistons[0].state, PistonState::SelfBlocked, "{:#?}", a.pistons);
        assert!(kinds(&a).contains(&FindingKind::SelfBlocked) && !a.is_sound());
    }

    #[test]
    fn walled_in_is_stuck_and_one_way_out_is_not() {
        let stuck = audit("# S <S >S S #");
        assert!(stuck.pistons.iter().all(|p| p.state == PistonState::Held));
        assert_eq!(kinds(&stuck), [FindingKind::Stuck]);
        assert_eq!(stuck.docks.len(), 2);
        assert!(stuck.docks.iter().all(|d| d.holds.len() == 1 && d.machines == [0]));

        let docked = audit("# S <S >S S .");
        let states: Vec<_> = docked.pistons.iter().map(|p| p.state).collect();
        assert_eq!(states, [PistonState::Held, PistonState::Ready]);
        assert_eq!(docked.pistons[0].load, 1);
        assert!(docked.is_sound() && docked.docks.len() == 1);
    }

    #[test]
    fn a_lone_piston_against_a_wall_is_only_a_warning() {
        let a = audit(">P #");
        assert_eq!((a.findings.len(), a.findings[0].severity), (1, Severity::Warning));
        assert!(a.is_sound());
    }

    #[test]
    fn an_extended_piston_and_its_head_belong_to_the_machine() {
        let build: BlockMap = [
            ([0, 0, 0], "sticky_piston[extended=true,facing=east]"),
            ([1, 0, 0], "piston_head[facing=east,type=sticky]"),
            ([2, 0, 0], "slime_block"),
            ([2, 1, 0], "stone"),
        ]
        .into_iter()
        .collect();
        let a = analyze_schematic(&build).unwrap();
        assert_eq!(a.machines[0].blocks.len(), 4);
        let p = &a.pistons[0];
        assert_eq!((p.push, p.pull, p.state), (0, 2, PistonState::Ready));
        assert!(a.docks.is_empty() && a.findings.is_empty(), "{a:#?}");
    }

    #[test]
    fn glazed_terracotta_belongs_only_where_it_is_caught() {
        let a = audit(">P S G G S\n.  S S S S\n.  . G . .");
        assert_eq!(a.machines[0].blocks.len(), 9);
        assert!(!a.machines[0].blocks.contains(&[2, 0, 2]));
    }

    #[test]
    fn metrics_are_ratios_of_the_machine_alone() {
        // Four blocks in a row of four, and scenery far away.
        let a = audit(">P S C C . . . C C");
        let m = &a.machines[0];
        assert_eq!((m.min, m.max, m.blocks.len()), ([0; 3], [3, 0, 0], 4));
        assert_eq!((m.compactness, m.peak_load, m.spare), (1.0, 3, 9));
        assert_eq!(m.utilization, 0.25);
    }

    #[test]
    fn unknown_blocks_are_listed_and_air_is_not() {
        let a = analyze_schematic([
            ([0, 0, 0], "minecraft:air"),
            ([1, 0, 0], "somemod:strange_machine[lit=true]"),
            ([2, 0, 0], "slime_block"),
        ])
        .unwrap();
        assert_eq!(a.blocks, 2);
        assert_eq!(a.unknown, ["somemod:strange_machine[lit=true]"]);
    }

    #[test]
    fn it_survives_json() {
        for text in [">P S C C . C", "# S <S >S S #", ">S S S\n>S S S"] {
            let a = audit(text);
            let json = serde_json::to_string(&a).unwrap();
            assert_eq!(serde_json::from_str::<SlimestoneAudit>(&json).unwrap(), a);
        }
    }
}
